
use eframe::egui::{self, RichText};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::Duration;

use crate::{download, game_dir_for, ACCENT, ERROR};

const API: &str = "https://api.modrinth.com/v2";

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent("LiteLauncher/0.1")
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build()
}

fn get_text(req: ureq::Request) -> Result<String, String> {
    req.call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())
}

#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Hit {
    project_id: String,
    title: String,
    description: String,
}

#[derive(Deserialize)]
struct SearchResp {
    #[serde(default)]
    hits: Vec<Hit>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct MFile {
    url: String,
    filename: String,
    primary: bool,
    size: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct MDep {
    project_id: Option<String>,
    dependency_type: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct MVersion {
    version_type: String,
    files: Vec<MFile>,
    dependencies: Vec<MDep>,
}

fn search(q: &str, version: &str, loader: &str) -> Result<Vec<Hit>, String> {
    let facets = serde_json::json!([
        ["project_type:mod"],
        [format!("categories:{loader}")],
        [format!("versions:{version}")]
    ])
    .to_string();
    let text = get_text(
        agent()
            .get(&format!("{API}/search"))
            .query("query", q)
            .query("facets", &facets)
            .query("limit", "20"),
    )?;
    let r: SearchResp = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(r.hits)
}

#[allow(clippy::too_many_arguments)]
fn install_project(
    agent: &ureq::Agent,
    project: &str,
    game_version: &str,
    loader: &str,
    mods_dir: &Path,
    visited: &mut HashSet<String>,
    names: &mut Vec<String>,
    depth: u32,
) -> Result<(), String> {
    if depth > 5 || !visited.insert(project.to_string()) {
        return Ok(());
    }
    let loaders = format!("[\"{loader}\"]");
    let gv = serde_json::json!([game_version]).to_string();
    let text = get_text(
        agent
            .get(&format!("{API}/project/{project}/version"))
            .query("loaders", &loaders)
            .query("game_versions", &gv),
    )
    .map_err(|e| format!("{project}: {e}"))?;
    let versions: Vec<MVersion> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let v = versions
        .iter()
        .find(|v| v.version_type == "release")
        .or_else(|| versions.first())
        .ok_or_else(|| format!("Для «{project}» нет версии под {game_version} ({loader})"))?;
    let f = v
        .files
        .iter()
        .find(|f| f.primary)
        .or_else(|| v.files.first())
        .ok_or("У мода нет файлов для загрузки")?;
    let fname = Path::new(&f.filename)
        .file_name()
        .map(|n| n.to_owned())
        .ok_or("Некорректное имя файла")?;

    fs::create_dir_all(mods_dir).map_err(|e| e.to_string())?;
    let dest = mods_dir.join(&fname);
    download(agent, &f.url, &dest, f.size)?;
    names.push(fname.to_string_lossy().to_string());

    for d in &v.dependencies {
        if d.dependency_type == "required" {
            if let Some(pid) = &d.project_id {
                install_project(
                    agent,
                    pid,
                    game_version,
                    loader,
                    mods_dir,
                    visited,
                    names,
                    depth + 1,
                )?;
            }
        }
    }
    Ok(())
}

fn short(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}

enum Msg {
    Search(Result<Vec<Hit>, String>),
    Install(Result<Vec<String>, String>),
}

#[derive(Default)]
pub struct ModsUi {
    query: String,
    results: Vec<Hit>,
    installed: Vec<String>,
    last_dir: PathBuf,
    rx: Option<Receiver<Msg>>,
    busy: bool,
    msg: Option<Result<String, String>>,
    show_installed: bool,
}

impl ModsUi {
    fn refresh(&mut self) {
        let mut v: Vec<String> = fs::read_dir(&self.last_dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.to_lowercase().ends_with(".jar"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        self.installed = v;
    }

    fn poll(&mut self) {
        let got = self.rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(m) = got {
            self.rx = None;
            self.busy = false;
            match m {
                Msg::Search(Ok(h)) => {
                    if h.is_empty() {
                        self.msg = Some(Err("Ничего не найдено для этой версии".to_string()));
                    }
                    self.results = h;
                }
                Msg::Search(Err(e)) => self.msg = Some(Err(e)),
                Msg::Install(Ok(names)) => {
                    self.msg = Some(Ok(format!("Установлено: {}", names.join(", "))));
                    self.refresh();
                }
                Msg::Install(Err(e)) => {
                    self.msg = Some(Err(e));
                    self.refresh();
                }
            }
        }
    }

    fn start_search(&mut self, ctx: &egui::Context, version: &str, loader: &str) {
        let (tx, rx) = channel();
        let q = self.query.trim().to_string();
        let v = version.to_string();
        let l = loader.to_string();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(Msg::Search(search(&q, &v, &l)));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.busy = true;
        self.msg = None;
    }

    fn start_install(&mut self, ctx: &egui::Context, project: String, version: &str, loader: &str) {
        let (tx, rx) = channel();
        let v = version.to_string();
        let l = loader.to_string();
        let dir = self.last_dir.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let ag = agent();
            let mut visited = HashSet::new();
            let mut names = Vec::new();
            let res = install_project(&ag, &project, &v, &l, &dir, &mut visited, &mut names, 0)
                .map(|_| names);
            let _ = tx.send(Msg::Install(res));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.busy = true;
        self.msg = None;
    }

    pub fn show(&mut self, ui: &mut egui::Ui, loader: &str, version: &str) {
        self.poll();

        if loader != "fabric" && loader != "forge" {
            ui.label(
                RichText::new(
                    "Моды работают с Fabric и Forge. Выберите загрузчик на вкладке «Играть».",
                )
                .color(ERROR),
            );
            return;
        }
        if version.is_empty() {
            ui.label("Подождите, загружается список версий...");
            return;
        }

        let dir = game_dir_for(loader, version).join("mods");
        if dir != self.last_dir {
            self.last_dir = dir;
            self.refresh();
        }

        let ctx = ui.ctx().clone();
        let mut do_search = false;
        let mut install: Option<String> = None;
        let mut delete: Option<String> = None;
        let loader_title = if loader == "forge" { "Forge" } else { "Fabric" };

        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Minecraft {version} · {loader_title}")).weak());
            ui.selectable_value(&mut self.show_installed, false, "Поиск");
            ui.selectable_value(
                &mut self.show_installed,
                true,
                format!("Установленные ({})", self.installed.len()),
            );
        });

        if loader == "fabric" {
            ui.horizontal(|ui| {
                ui.label("Быстро:");
                for (title, slug) in [
                    ("Fabric API", "fabric-api"),
                    ("Sodium", "sodium"),
                    ("Iris Shaders", "iris"),
                ] {
                    if ui.add_enabled(!self.busy, egui::Button::new(title)).clicked() {
                        install = Some(slug.to_string());
                    }
                }
                if self.busy {
                    ui.spinner();
                }
            });
        } else if self.busy {
            ui.spinner();
        }

        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Название мода (пусто = популярные)")
                    .desired_width(300.0),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.add_enabled(!self.busy, egui::Button::new("Найти")).clicked()
                || (enter && !self.busy)
            {
                do_search = true;
            }
        });

        match &self.msg {
            Some(Ok(t)) => {
                ui.label(RichText::new(t).color(ACCENT));
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(ERROR));
            }
            None => {}
        }

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if self.show_installed {
                if self.installed.is_empty() {
                    ui.label(RichText::new("Модов пока нет").weak());
                }
                for name in &self.installed {
                    ui.horizontal(|ui| {
                        ui.label(name);
                        if ui.small_button("Удалить").clicked() {
                            delete = Some(name.clone());
                        }
                    });
                }
            } else {
                for h in &self.results {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&h.title).strong());
                            ui.label(RichText::new(short(&h.description, 70)).weak());
                        });
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .add_enabled(!self.busy, egui::Button::new("Установить"))
                                    .clicked()
                                {
                                    install = Some(h.project_id.clone());
                                }
                            },
                        );
                    });
                    ui.separator();
                }
            }
        });

        if let Some(f) = delete {
            let _ = fs::remove_file(self.last_dir.join(&f));
            self.refresh();
        }
        if do_search {
            self.show_installed = false;
            self.start_search(&ctx, version, loader);
        }
        if let Some(p) = install {
            self.start_install(&ctx, p, version, loader);
        }
    }
}