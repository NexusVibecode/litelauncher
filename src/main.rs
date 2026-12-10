#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Visuals};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

mod mods;

const MANIFEST_URL: &str = "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json";
const ELY_AUTH: &str = "https://authserver.ely.by/auth";
const AUTHLIB_META: &str = "https://authlib-injector.yushi.moe/artifact/latest.json";
const FABRIC_META: &str = "https://meta.fabricmc.net/v2/versions/loader";

// Цвета: меняйте значения from_rgb(красный, зелёный, синий)
const BG: Color32 = Color32::from_rgb(0, 0, 0);
const SURFACE: Color32 = Color32::from_rgb(18, 18, 18);
const SURFACE_HIGH: Color32 = Color32::from_rgb(32, 32, 32);
const HOVER: Color32 = Color32::from_rgb(48, 48, 48);
const ACCENT: Color32 = Color32::from_rgb(46, 204, 113);
const ON_ACCENT: Color32 = Color32::from_rgb(0, 0, 0);
const TEXT: Color32 = Color32::from_rgb(235, 235, 235);
const ERROR: Color32 = Color32::from_rgb(255, 100, 100);

// =====================================================================
//  Папки, аккаунты и настройки
// =====================================================================

fn base_dir() -> PathBuf {
    let root = if cfg!(windows) {
        std::env::var_os("APPDATA")
    } else {
        std::env::var_os("HOME")
    };
    root.map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".litelauncher")
}

// Папка игры: у Vanilla общая, у Fabric/Forge своя для каждой версии (чтобы моды не конфликтовали)
fn game_dir_for(loader: &str, id: &str) -> PathBuf {
    if loader == "fabric" || loader == "forge" {
        base_dir().join("instances").join(format!("{loader}-{id}"))
    } else {
        base_dir().join("game")
    }
}

fn open_mods_folder(cfg: &Config) {
    let dir = game_dir_for(&cfg.loader, &cfg.version).join("mods");
    let _ = fs::create_dir_all(&dir);
    let prog = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(prog).arg(&dir).spawn();
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(default)]
struct Account {
    ely: bool,
    name: String,
    uuid: String,
    access_token: String,
    client_token: String,
}

impl Account {
    fn offline(name: &str) -> Self {
        Self {
            ely: false,
            name: name.to_string(),
            uuid: offline_uuid(name),
            access_token: String::new(),
            client_token: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Config {
    version: String,
    loader: String,
    ram_mb: u32,
    java_path: String,
    auto_java: bool,
    accounts: Vec<Account>,
    selected: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: String::new(),
            loader: "vanilla".to_string(),
            ram_mb: 2048,
            java_path: "java".to_string(),
            auto_java: true,
            accounts: vec![Account::offline("Player")],
            selected: 0,
        }
    }
}

impl Config {
    fn path() -> PathBuf {
        base_dir().join("config.json")
    }
    fn load() -> Self {
        let mut c: Config = fs::read(Self::path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if c.accounts.is_empty() {
            c.accounts.push(Account::offline("Player"));
        }
        if c.selected >= c.accounts.len() {
            c.selected = 0;
        }
        if c.loader != "fabric" && c.loader != "forge" {
            c.loader = "vanilla".to_string();
        }
        c
    }
    fn save(&self) {
        let _ = fs::create_dir_all(base_dir());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = fs::write(Self::path(), s);
        }
    }
}

fn valid_nick(n: &str) -> bool {
    (3..=16).contains(&n.len()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// Одинаковый UUID для одного и того же ника
fn offline_uuid(name: &str) -> String {
    fn fnv(seed: u64, s: &str) -> u64 {
        let mut h = seed;
        for b in s.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
    let a = fnv(0xcbf29ce484222325, name);
    let b = fnv(0x84222325cbf29ce4, name);
    format!("{:016x}{:016x}", a, b)
}

fn rand_token() -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    offline_uuid(&format!("{n}"))
}

// =====================================================================
//  Ely.by
// =====================================================================

fn ely_post(path: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    let url = format!("{ELY_AUTH}/{path}");
    let res = http_agent()
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string());
    match res {
        Ok(r) => {
            let s = r.into_string().map_err(|e| e.to_string())?;
            if s.trim().is_empty() {
                Ok(serde_json::Value::Null)
            } else {
                serde_json::from_str(&s).map_err(|e| e.to_string())
            }
        }
        Err(ureq::Error::Status(_, r)) => {
            let s = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&s)
                .ok()
                .and_then(|v| v.get("errorMessage").and_then(|m| m.as_str()).map(String::from))
                .unwrap_or(s);
            let low = msg.to_lowercase();
            if low.contains("two factor") {
                Err("Включена двухфакторная защита: введите пароль в формате пароль:код".to_string())
            } else if low.contains("invalid credentials") {
                Err("Неверный логин или пароль".to_string())
            } else {
                Err(msg)
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

fn ely_login(user: &str, pass: &str) -> Result<Account, String> {
    if user.is_empty() || pass.is_empty() {
        return Err("Введите логин и пароль".to_string());
    }
    let client_token = rand_token();
    let v = ely_post(
        "authenticate",
        serde_json::json!({
            "username": user,
            "password": pass,
            "clientToken": client_token,
            "requestUser": false
        }),
    )?;
    let access = v
        .get("accessToken")
        .and_then(|x| x.as_str())
        .ok_or("Ely.by не вернул токен")?
        .to_string();
    let ct = v
        .get("clientToken")
        .and_then(|x| x.as_str())
        .map(String::from)
        .unwrap_or_else(|| client_token.clone());
    let p = v.get("selectedProfile").ok_or("В аккаунте нет игрового профиля")?;
    let id = p.get("id").and_then(|x| x.as_str()).ok_or("Нет id профиля")?;
    let name = p.get("name").and_then(|x| x.as_str()).ok_or("Нет имени профиля")?;
    Ok(Account {
        ely: true,
        name: name.to_string(),
        uuid: id.to_string(),
        access_token: access,
        client_token: ct,
    })
}

// Проверяет токен, при необходимости обновляет
fn ely_ensure(acc: &Account) -> Result<Account, String> {
    let ok = ely_post("validate", serde_json::json!({ "accessToken": acc.access_token })).is_ok();
    if ok {
        return Ok(acc.clone());
    }
    let v = ely_post(
        "refresh",
        serde_json::json!({
            "accessToken": acc.access_token,
            "clientToken": acc.client_token
        }),
    )
    .map_err(|_| "Сессия Ely.by истекла. Войдите заново на вкладке «Аккаунты».".to_string())?;
    let token = v
        .get("accessToken")
        .and_then(|t| t.as_str())
        .ok_or("Ely.by не вернул токен")?;
    let mut a = acc.clone();
    a.access_token = token.to_string();
    Ok(a)
}

fn ensure_authlib(agent: &ureq::Agent, shared: &Arc<Shared>) -> Result<PathBuf, String> {
    let jar = base_dir().join("authlib-injector.jar");
    if jar.exists() {
        return Ok(jar);
    }
    shared.set("Загрузка authlib-injector...");
    let text = agent
        .get(AUTHLIB_META)
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    let meta: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let url = meta
        .get("download_url")
        .and_then(|u| u.as_str())
        .ok_or("Не удалось получить ссылку на authlib-injector")?;
    download(agent, url, &jar, None)?;
    Ok(jar)
}

// =====================================================================
//  Список версий (манифест Mojang)
// =====================================================================

#[derive(Deserialize)]
#[allow(dead_code)]
struct VersionEntry {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    url: String,
}

#[derive(Deserialize)]
struct Latest {
    release: String,
    snapshot: String,
}

#[derive(Deserialize)]
struct Manifest {
    latest: Latest,
    versions: Vec<VersionEntry>,
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build()
}

// Если интернета нет, берём сохранённую копию списка
fn fetch_manifest() -> Result<Manifest, String> {
    let cache = base_dir().join("version_manifest.json");
    let online = http_agent()
        .get(MANIFEST_URL)
        .call()
        .map_err(|e| e.to_string())
        .and_then(|r| r.into_string().map_err(|e| e.to_string()))
        .and_then(|s| {
            serde_json::from_str::<Manifest>(&s)
                .map(|m| (m, s))
                .map_err(|e| e.to_string())
        });
    match online {
        Ok((m, raw)) => {
            let _ = fs::create_dir_all(base_dir());
            let _ = fs::write(&cache, raw);
            Ok(m)
        }
        Err(e) => fs::read(&cache)
            .ok()
            .and_then(|b| serde_json::from_slice::<Manifest>(&b).ok())
            .ok_or(e),
    }
}

enum Load {
    Loading,
    Done(Manifest),
    Failed(String),
}

// =====================================================================
//  Описание версии (JSON версии Minecraft)
// =====================================================================

#[derive(Deserialize)]
#[allow(dead_code)]
struct VersionJson {
    id: String,
    #[serde(rename = "mainClass")]
    main_class: String,
    #[serde(rename = "minecraftArguments")]
    minecraft_arguments: Option<String>,
    arguments: Option<Arguments>,
    #[serde(rename = "assetIndex")]
    asset_index: FileRef,
    downloads: VDownloads,
    libraries: Vec<Library>,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "javaVersion")]
    java_version: Option<JavaVersion>,
}

#[derive(Deserialize)]
struct JavaVersion {
    #[serde(rename = "majorVersion")]
    major_version: u32,
}

#[derive(Deserialize, Default)]
struct Arguments {
    #[serde(default)]
    game: Vec<serde_json::Value>,
    #[serde(default)]
    jvm: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct FileRef {
    #[serde(default)]
    id: String,
    url: String,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct VDownloads {
    client: FileRef,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct Library {
    name: String,
    downloads: Option<LibDownloads>,
    natives: Option<HashMap<String, String>>,
    rules: Option<Vec<Rule>>,
    extract: Option<Extract>,
    url: Option<String>, // у библиотек Fabric/Forge: адрес maven-репозитория
}

#[derive(Deserialize)]
struct LibDownloads {
    artifact: Option<Artifact>,
    classifiers: Option<HashMap<String, Artifact>>,
}

#[derive(Deserialize)]
struct Artifact {
    path: String,
    #[serde(default)]
    url: String,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct Extract {
    exclude: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Rule {
    action: String,
    os: Option<OsRule>,
    features: Option<HashMap<String, bool>>,
}

#[derive(Deserialize)]
struct OsRule {
    name: Option<String>,
    arch: Option<String>,
    version: Option<String>,
}

#[derive(Deserialize)]
struct AssetIndex {
    objects: HashMap<String, AssetObj>,
    #[serde(rename = "virtual", default)]
    is_virtual: bool,
    #[serde(default)]
    map_to_resources: bool,
}

#[derive(Deserialize)]
struct AssetObj {
    hash: String,
    size: u64,
}

fn os_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}

fn arch_name() -> &'static str {
    if cfg!(target_arch = "x86") {
        "x86"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    }
}

fn rule_applies(r: &Rule) -> bool {
    if r.features.is_some() {
        return false; // демо, свой размер окна и т.п. нам не нужны
    }
    if let Some(os) = &r.os {
        if let Some(n) = &os.name {
            if n != os_name() {
                return false;
            }
        }
        if let Some(a) = &os.arch {
            if a != arch_name() {
                return false;
            }
        }
        if os.version.is_some() {
            return false;
        }
    }
    true
}

fn rules_allow(rules: &Option<Vec<Rule>>) -> bool {
    let Some(rules) = rules else { return true };
    if rules.is_empty() {
        return true;
    }
    let mut allowed = false;
    for r in rules {
        if rule_applies(r) {
            allowed = r.action == "allow";
        }
    }
    allowed
}

fn subst(s: &str, vars: &HashMap<&str, String>) -> String {
    let mut out = s.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("${{{}}}", k), v);
    }
    out
}

fn collect_args(list: &[serde_json::Value], vars: &HashMap<&str, String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in list {
        match item {
            serde_json::Value::String(s) => out.push(subst(s, vars)),
            serde_json::Value::Object(o) => {
                let rules: Option<Vec<Rule>> = o
                    .get("rules")
                    .and_then(|r| serde_json::from_value(r.clone()).ok());
                if !rules_allow(&rules) {
                    continue;
                }
                match o.get("value") {
                    Some(serde_json::Value::String(s)) => out.push(subst(s, vars)),
                    Some(serde_json::Value::Array(a)) => {
                        for v in a {
                            if let serde_json::Value::String(s) = v {
                                out.push(subst(s, vars));
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

// =====================================================================
//  Fabric
// =====================================================================

// "group.id:artifact:version[:classifier][@ext]" -> "group/id/artifact/version/artifact-version.jar"
fn maven_path(name: &str) -> String {
    let (coords, ext) = match name.split_once('@') {
        Some((c, e)) => (c, e),
        None => (name, "jar"),
    };
    let p: Vec<&str> = coords.split(':').collect();
    if p.len() < 3 {
        return String::new();
    }
    let g = p[0].replace('.', "/");
    let (a, v) = (p[1], p[2]);
    let file = if p.len() > 3 {
        format!("{a}-{v}-{}.{ext}", p[3])
    } else {
        format!("{a}-{v}.{ext}")
    };
    format!("{g}/{a}/{v}/{file}")
}

// Склеивает профиль загрузчика (Fabric/Forge) с ванильным JSON версии
fn merge_profile(mut parent: serde_json::Value, child: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    if let Some(m) = child.get("mainClass") {
        parent["mainClass"] = m.clone();
    }
    if let Some(m) = child.get("minecraftArguments") {
        parent["minecraftArguments"] = m.clone();
    }
    let mut libs: Vec<Value> = child
        .get("libraries")
        .and_then(|l| l.as_array())
        .cloned()
        .unwrap_or_default();
    if let Some(pl) = parent.get("libraries").and_then(|l| l.as_array()) {
        libs.extend(pl.iter().cloned());
    }
    parent["libraries"] = Value::Array(libs);

    for key in ["game", "jvm"] {
        let extra: Vec<Value> = child
            .get("arguments")
            .and_then(|a| a.get(key))
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default();
        if extra.is_empty() {
            continue;
        }
        if let Some(args) = parent.get_mut("arguments") {
            let mut cur: Vec<Value> = args
                .get(key)
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default();
            cur.extend(extra);
            args[key] = Value::Array(cur);
        }
    }
    parent
}

fn prepare_fabric(
    agent: &ureq::Agent,
    id: &str,
    vanilla_json: &Path,
) -> Result<(VersionJson, String), String> {
    let enc = id.replace(' ', "%20");
    let list_text = agent
        .get(&format!("{FABRIC_META}/{enc}"))
        .call()
        .map_err(|e| format!("Fabric: не удалось получить данные для {id}: {e}"))?
        .into_string()
        .map_err(|e| e.to_string())?;
    let list: serde_json::Value = serde_json::from_str(&list_text).map_err(|e| e.to_string())?;
    let arr = list.as_array().cloned().unwrap_or_default();
    let pick = arr
        .iter()
        .find(|e| e["loader"]["stable"].as_bool() == Some(true))
        .or_else(|| arr.first())
        .ok_or(format!("Fabric не поддерживает версию {id}"))?;
    let loader_ver = pick["loader"]["version"]
        .as_str()
        .ok_or("Fabric: не найдена версия загрузчика")?
        .to_string();

    let pid = format!("fabric-loader-{loader_ver}-{id}");
    let ppath = base_dir().join("versions").join(&pid).join(format!("{pid}.json"));
    let url = format!("{FABRIC_META}/{enc}/{loader_ver}/profile/json");
    download(agent, &url, &ppath, None)?;

    let parent: serde_json::Value =
        serde_json::from_slice(&fs::read(vanilla_json).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let child: serde_json::Value =
        serde_json::from_slice(&fs::read(&ppath).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let merged = merge_profile(parent, child);
    let v: VersionJson =
        serde_json::from_value(merged).map_err(|e| format!("Ошибка профиля Fabric: {e}"))?;
    Ok((v, pid))
}

// =====================================================================
//  Forge
// =====================================================================

const FORGE_PROMOS: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";

// Ключ библиотеки без версии: группа:артефакт[:классификатор]
fn lib_key(name: &str) -> String {
    let p: Vec<&str> = name.split(':').collect();
    if p.len() >= 4 {
        format!("{}:{}:{}", p[0], p[1], p[3])
    } else if p.len() >= 2 {
        format!("{}:{}", p[0], p[1])
    } else {
        name.to_string()
    }
}

fn forge_mc_supported(id: &str) -> Result<(), String> {
    if let Some(rest) = id.strip_prefix("1.") {
        let mut it = rest.split('.');
        let minor: u32 = it
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or("Forge: непонятная версия Minecraft")?;
        let patch: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if minor < 12 || (minor == 12 && patch < 2) {
            return Err("Forge в LiteLauncher поддерживается с версии 1.12.2".to_string());
        }
    }
    Ok(())
}

// Ищет уже установленный профиль Forge в папке versions
fn find_forge_profile(mc: &str, fv: Option<&str>) -> Option<String> {
    let dir = base_dir().join("versions");
    let prefix = format!("{mc}-");
    let mut best: Option<String> = None;
    for e in fs::read_dir(dir).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with(&prefix) || !name.to_lowercase().contains("forge") {
            continue;
        }
        if let Some(f) = fv {
            if !name.contains(f) {
                continue;
            }
        }
        if e.path().join(format!("{name}.json")).exists() {
            best = match best {
                Some(b) if b >= name => Some(b),
                _ => Some(name),
            };
        }
    }
    best
}

fn forge_version_for(agent: &ureq::Agent, mc: &str) -> Result<String, String> {
    let text = agent
        .get(FORGE_PROMOS)
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let promos = v.get("promos").ok_or("Некорректный ответ сервера Forge")?;
    for kind in ["recommended", "latest"] {
        if let Some(s) = promos
            .get(format!("{mc}-{kind}").as_str())
            .and_then(|x| x.as_str())
        {
            return Ok(s.to_string());
        }
    }
    Err(format!("Для версии {mc} нет Forge"))
}

fn install_forge(
    agent: &ureq::Agent,
    id: &str,
    fv: &str,
    vanilla_json: &Path,
    java: &str,
    shared: &Arc<Shared>,
) -> Result<(), String> {
    let base = base_dir();

    // Установщику нужен ванильный клиент
    shared.set("Подготовка Forge: загрузка Minecraft...");
    let vj: VersionJson =
        serde_json::from_slice(&fs::read(vanilla_json).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    download(
        agent,
        &vj.downloads.client.url,
        &base.join("versions").join(id).join(format!("{id}.jar")),
        vj.downloads.client.size,
    )?;

    // Установщик требует этот файл
    let lp = base.join("launcher_profiles.json");
    if !lp.exists() {
        fs::write(&lp, "{\"profiles\":{}}").map_err(|e| e.to_string())?;
    }

    shared.set("Загрузка установщика Forge...");
    let mut installer: Option<PathBuf> = None;
    let mut last = String::new();
    for slug in [format!("{id}-{fv}"), format!("{id}-{fv}-{id}")] {
        let url = format!("{FORGE_MAVEN}/{slug}/forge-{slug}-installer.jar");
        let dest = base
            .join("forge-installers")
            .join(format!("forge-{slug}-installer.jar"));
        match download(agent, &url, &dest, None) {
            Ok(_) => {
                installer = Some(dest);
                break;
            }
            Err(e) => last = e,
        }
    }
    let installer =
        installer.ok_or_else(|| format!("Не удалось скачать установщик Forge: {last}"))?;

    shared.set("Установка Forge (1-3 минуты, не закрывайте лаунчер)...");
    let log_dir = base.join("logs");
    fs::create_dir_all(&log_dir).map_err(|e| e.to_string())?;
    let log_path = log_dir.join("forge-installer.log");
    let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;

    let mut cmd = Command::new(java);
    cmd.arg("-jar")
        .arg(&installer)
        .arg("--installClient")
        .arg(&base)
        .current_dir(&base)
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log2));
    no_window(&mut cmd);
    let status = cmd
        .status()
        .map_err(|e| format!("Не удалось запустить Java ({java}): {e}"))?;
    if !status.success() {
        return Err(format!(
            "Установщик Forge завершился с ошибкой. Лог: {}",
            log_path.display()
        ));
    }
    Ok(())
}

fn prepare_forge(
    agent: &ureq::Agent,
    id: &str,
    vanilla_json: &Path,
    java: &str,
    shared: &Arc<Shared>,
) -> Result<(VersionJson, String), String> {
    forge_mc_supported(id)?;
    let base = base_dir();

    let fv = forge_version_for(agent, id);
    let found = match &fv {
        Ok(v) => find_forge_profile(id, Some(v.as_str())),
        Err(_) => find_forge_profile(id, None), // нет интернета: берём установленный
    };
    let pid = match found {
        Some(p) => p,
        None => {
            let fv = fv?;
            install_forge(agent, id, &fv, vanilla_json, java, shared)?;
            find_forge_profile(id, Some(fv.as_str())).ok_or_else(|| {
                format!(
                    "Установщик Forge не создал профиль. Лог: {}",
                    base.join("logs").join("forge-installer.log").display()
                )
            })?
        }
    };

    let ppath = base.join("versions").join(&pid).join(format!("{pid}.json"));
    let parent: serde_json::Value =
        serde_json::from_slice(&fs::read(vanilla_json).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let child: serde_json::Value =
        serde_json::from_slice(&fs::read(&ppath).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let merged = merge_profile(parent, child);
    let v: VersionJson =
        serde_json::from_value(merged).map_err(|e| format!("Ошибка профиля Forge: {e}"))?;
    Ok((v, pid))
}

// =====================================================================
//  Скачивание
// =====================================================================

struct Job {
    url: String,
    dest: PathBuf,
    size: Option<u64>,
}

fn download(agent: &ureq::Agent, url: &str, dest: &Path, size: Option<u64>) -> Result<(), String> {
    if let Ok(md) = fs::metadata(dest) {
        match size {
            Some(s) if md.len() != s => {}
            _ => return Ok(()),
        }
    }
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    let tmp = dest.with_file_name(name);

    let resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
    std::io::copy(&mut reader, &mut f).map_err(|e| e.to_string())?;
    drop(f);
    fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
    Ok(())
}

struct Shared {
    status: Mutex<String>,
    done: AtomicUsize,
    total: AtomicUsize,
    finished: Mutex<Option<Result<String, String>>>,
    refreshed: Mutex<Option<Account>>,
}

impl Shared {
    fn new() -> Self {
        Self {
            status: Mutex::new(String::new()),
            done: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            finished: Mutex::new(None),
            refreshed: Mutex::new(None),
        }
    }
    fn set(&self, s: &str) {
        *self.status.lock().unwrap() = s.to_string();
    }
}

fn download_all(
    agent: &ureq::Agent,
    jobs: Vec<Job>,
    shared: &Arc<Shared>,
    ctx: &egui::Context,
) -> Result<(), String> {
    shared.total.store(jobs.len(), Ordering::Relaxed);
    shared.done.store(0, Ordering::Relaxed);
    let queue = Arc::new(Mutex::new(jobs));
    let first_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut handles = Vec::new();

    for _ in 0..12 {
        let queue = queue.clone();
        let agent = agent.clone();
        let shared = shared.clone();
        let first_err = first_err.clone();
        let ctx = ctx.clone();
        handles.push(thread::spawn(move || loop {
            if first_err.lock().unwrap().is_some() {
                break;
            }
            let job = queue.lock().unwrap().pop();
            let Some(job) = job else { break };
            let mut res = Err(String::new());
            for _ in 0..3 {
                res = download(&agent, &job.url, &job.dest, job.size);
                if res.is_ok() {
                    break;
                }
            }
            match res {
                Ok(_) => {
                    shared.done.fetch_add(1, Ordering::Relaxed);
                    ctx.request_repaint();
                }
                Err(e) => {
                    *first_err.lock().unwrap() = Some(format!("{}: {}", job.url, e));
                    break;
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    let err = first_err.lock().unwrap().take();
    match err {
        Some(e) => Err(format!("Ошибка загрузки: {e}")),
        None => Ok(()),
    }
}

fn extract_natives(jar: &Path, out: &Path, exclude: &[String]) -> Result<(), String> {
    let f = fs::File::open(jar).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
        if file.is_dir() {
            continue;
        }
        let name = file.name().to_string();
        if exclude.iter().any(|x| name.starts_with(x.as_str())) {
            continue;
        }
        let Some(fname) = Path::new(&name).file_name() else { continue };
        let dest = out.join(fname);
        if dest.exists() {
            continue;
        }
        let mut o = fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut o).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// =====================================================================
//  Запуск игры
// =====================================================================

fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // не открывать чёрное окно консоли
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

fn java_major(java: &str) -> Option<u32> {
    let mut cmd = Command::new(java);
    cmd.arg("-version");
    no_window(&mut cmd);
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr).to_string();
    let start = text.find('"')? + 1;
    let rest = &text[start..];
    let end = rest.find('"')?;
    let ver = &rest[..end];
    let mut parts = ver.split(|c| c == '.' || c == '-' || c == '+' || c == '_');
    let first = parts.next()?.parse::<u32>().ok()?;
    if first == 1 {
        parts.next()?.parse::<u32>().ok()
    } else {
        Some(first)
    }
}

// =====================================================================
//  Автоматическая Java
// =====================================================================

// Какую Java ставить под требование версии Minecraft
fn pick_java(req: u32) -> u32 {
    if req <= 8 {
        8
    } else if req <= 17 {
        17
    } else if req <= 21 {
        21
    } else {
        req
    }
}

// Распаковка zip без верхней папки (jdk-17.0.x-jre/...)
fn extract_zip_strip1(zip_path: &Path, out: &Path) -> Result<(), String> {
    let f = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(enc) = file.enclosed_name() else { continue };
        let rel: PathBuf = enc.components().skip(1).collect();
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dest = out.join(&rel);
        if file.is_dir() {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut o = fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut o).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// Скачивает JRE нужной версии (один раз) и возвращает путь к java.exe
fn ensure_java(major: u32, agent: &ureq::Agent, shared: &Arc<Shared>) -> Result<String, String> {
    if !cfg!(windows) {
        return Err(format!(
            "Автозагрузка Java работает только в Windows. Установите Java {major} и укажите путь в Настройках (отключив автозагрузку)."
        ));
    }
    let root = base_dir().join("runtime");
    let dir = root.join(format!("jre-{major}"));
    let exe = dir.join("bin").join("java.exe");
    if exe.exists() {
        return Ok(exe.to_string_lossy().to_string());
    }

    let arch = if cfg!(target_arch = "aarch64") { "aarch64" } else { "x64" };
    shared.set(&format!("Загрузка Java {major} (около 50 МБ, один раз)..."));
    let url = format!(
        "https://api.adoptium.net/v3/binary/latest/{major}/ga/windows/{arch}/jre/hotspot/normal/eclipse"
    );
    let zip_path = root.join(format!("jre-{major}.zip"));
    download(agent, &url, &zip_path, None)
        .map_err(|e| format!("Не удалось скачать Java {major}: {e}"))?;

    shared.set(&format!("Распаковка Java {major}..."));
    let tmp = root.join(format!("jre-{major}.tmp"));
    let _ = fs::remove_dir_all(&tmp);
    if let Err(e) = extract_zip_strip1(&zip_path, &tmp) {
        let _ = fs::remove_file(&zip_path);
        let _ = fs::remove_dir_all(&tmp);
        return Err(format!("Ошибка распаковки Java {major}: {e}"));
    }
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&tmp, &dir).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&zip_path);

    if !exe.exists() {
        return Err(format!("После распаковки Java {major} не найден java.exe"));
    }
    Ok(exe.to_string_lossy().to_string())
}

// Выбирает Java для запуска: из настроек или автоматическую
fn resolve_java(
    cfg: &Config,
    need: u32,
    agent: &ureq::Agent,
    shared: &Arc<Shared>,
) -> Result<String, String> {
    if !cfg.auto_java {
        return Ok(cfg.java_path.clone());
    }
    let want = pick_java(need);
    if java_major(&cfg.java_path) == Some(want) {
        return Ok(cfg.java_path.clone());
    }
    ensure_java(want, agent, shared)
}

fn run_launch(
    cfg: &Config,
    account: &Account,
    id: &str,
    url: &str,
    shared: &Arc<Shared>,
    ctx: &egui::Context,
) -> Result<String, String> {
    let base = base_dir();
    let game_dir = game_dir_for(&cfg.loader, id);
    let assets_dir = base.join("assets");
    let agent = http_agent();
    fs::create_dir_all(&game_dir).map_err(|e| e.to_string())?;

    // 0. Аккаунт Ely.by: проверка и обновление токена
    let mut acc = account.clone();
    if acc.ely {
        shared.set("Проверка аккаунта Ely.by...");
        acc = ely_ensure(&acc)?;
        if acc.access_token != account.access_token {
            *shared.refreshed.lock().unwrap() = Some(acc.clone());
        }
    }

    // 1. JSON версии (и профиль загрузчика, если выбран)
    shared.set("Получение информации о версии...");
    let vdir = base.join("versions").join(id);
    let vjson_path = vdir.join(format!("{id}.json"));
    download(&agent, url, &vjson_path, None)?;

    // Нужная версия Java (из описания версии Minecraft)
    let need: u32 = fs::read(&vjson_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["javaVersion"]["majorVersion"].as_u64())
        .map(|n| n as u32)
        .unwrap_or(8);
    let java = resolve_java(cfg, need, &agent, shared)?;

    let (vjson, profile_id): (VersionJson, String) = if cfg.loader == "fabric" {
        shared.set("Получение Fabric...");
        prepare_fabric(&agent, id, &vjson_path)?
    } else if cfg.loader == "forge" {
        shared.set("Подготовка Forge...");
        prepare_forge(&agent, id, &vjson_path, &java, shared)?
    } else {
        (
            serde_json::from_slice(&fs::read(&vjson_path).map_err(|e| e.to_string())?)
                .map_err(|e| format!("Ошибка чтения JSON версии: {e}"))?,
            id.to_string(),
        )
    };

    // 2. Проверка Java
    let have = java_major(&java).ok_or_else(|| {
        "Java не найдена. Установите Java или укажите путь к ней в Настройках.".to_string()
    })?;
    if let Some(jv) = &vjson.java_version {
        if have < jv.major_version {
            return Err(format!(
                "Для версии {id} нужна Java {}+, а у вас Java {have}. Укажите другую Java в Настройках.",
                jv.major_version
            ));
        }
    }

    // 3. Список файлов для скачивания
    let mut jobs: Vec<Job> = Vec::new();
    let mut classpath: Vec<String> = Vec::new();
    let mut natives: Vec<(PathBuf, Vec<String>)> = Vec::new();

    let mut seen_keys: HashSet<String> = HashSet::new();
    for lib in &vjson.libraries {
        if !rules_allow(&lib.rules) {
            continue;
        }
        // Одна и та же библиотека двух версий: берём первую (версию загрузчика)
        if !seen_keys.insert(lib_key(&lib.name)) {
            continue;
        }
        let Some(dl) = &lib.downloads else {
            // Библиотека Fabric / старого Forge: maven-координаты (+ адрес репозитория)
            let path = maven_path(&lib.name);
            if !path.is_empty() {
                let p = base.join("libraries").join(&path);
                classpath.push(p.to_string_lossy().to_string());
                if let Some(repo) = &lib.url {
                    jobs.push(Job {
                        url: format!("{}/{}", repo.trim_end_matches('/'), path),
                        dest: p,
                        size: None,
                    });
                }
            }
            continue;
        };
        if let Some(a) = &dl.artifact {
            let p = base.join("libraries").join(&a.path);
            classpath.push(p.to_string_lossy().to_string());
            if !a.url.is_empty() {
                jobs.push(Job { url: a.url.clone(), dest: p, size: a.size });
            }
        }
        if let (Some(map), Some(cls)) = (&lib.natives, &dl.classifiers) {
            if let Some(key) = map.get(os_name()) {
                let key = key.replace("${arch}", "64");
                if let Some(a) = cls.get(&key) {
                    let p = base.join("libraries").join(&a.path);
                    let exclude = lib
                        .extract
                        .as_ref()
                        .and_then(|e| e.exclude.clone())
                        .unwrap_or_default();
                    jobs.push(Job { url: a.url.clone(), dest: p.clone(), size: a.size });
                    natives.push((p, exclude));
                }
            }
        }
    }

    let client_jar = vdir.join(format!("{id}.jar"));
    jobs.push(Job {
        url: vjson.downloads.client.url.clone(),
        dest: client_jar.clone(),
        size: vjson.downloads.client.size,
    });
    classpath.push(client_jar.to_string_lossy().to_string());

    // Ассеты (звуки, языки и т.д.)
    shared.set("Получение списка ассетов...");
    let index_path = assets_dir
        .join("indexes")
        .join(format!("{}.json", vjson.asset_index.id));
    download(&agent, &vjson.asset_index.url, &index_path, vjson.asset_index.size)?;
    let index: AssetIndex =
        serde_json::from_slice(&fs::read(&index_path).map_err(|e| e.to_string())?)
            .map_err(|e| format!("Ошибка чтения индекса ассетов: {e}"))?;
    for obj in index.objects.values() {
        let pre = &obj.hash[..2];
        jobs.push(Job {
            url: format!("https://resources.download.minecraft.net/{pre}/{}", obj.hash),
            dest: assets_dir.join("objects").join(pre).join(&obj.hash),
            size: Some(obj.size),
        });
    }

    let mut seen = HashSet::new();
    jobs.retain(|j| seen.insert(j.dest.clone()));
    let mut seen_cp = HashSet::new();
    classpath.retain(|p| seen_cp.insert(p.clone()));

    // 4. Скачивание
    shared.set("Загрузка файлов:");
    download_all(&agent, jobs, shared, ctx)?;

    // authlib-injector для Ely.by
    let authlib = if acc.ely {
        Some(ensure_authlib(&agent, shared)?)
    } else {
        None
    };

    // 5. Нативные библиотеки (старые версии)
    shared.set("Подготовка файлов...");
    let natives_dir = base.join("natives").join(id);
    fs::create_dir_all(&natives_dir).map_err(|e| e.to_string())?;
    for (jar, exclude) in &natives {
        extract_natives(jar, &natives_dir, exclude)?;
    }

    // Ассеты старых версий (legacy / pre-1.6)
    let mut game_assets = assets_dir.clone();
    if index.is_virtual || index.map_to_resources {
        let target = if index.map_to_resources {
            game_dir.join("resources")
        } else {
            assets_dir.join("virtual").join(&vjson.asset_index.id)
        };
        for (name, obj) in &index.objects {
            let dest = target.join(name);
            if dest.exists() {
                continue;
            }
            if let Some(p) = dest.parent() {
                let _ = fs::create_dir_all(p);
            }
            let src = assets_dir.join("objects").join(&obj.hash[..2]).join(&obj.hash);
            let _ = fs::copy(src, dest);
        }
        if !index.map_to_resources {
            game_assets = target;
        }
    }

    // 6. Аргументы запуска
    let sep = if cfg!(windows) { ";" } else { ":" };
    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", acc.name.clone());
    vars.insert(
        "version_name",
        if cfg.loader == "forge" { id.to_string() } else { profile_id.clone() },
    );
    vars.insert("game_directory", game_dir.to_string_lossy().to_string());
    vars.insert("assets_root", assets_dir.to_string_lossy().to_string());
    vars.insert("game_assets", game_assets.to_string_lossy().to_string());
    vars.insert("assets_index_name", vjson.asset_index.id.clone());
    vars.insert("auth_uuid", acc.uuid.clone());
    let token = if acc.ely { acc.access_token.clone() } else { "0".to_string() };
    vars.insert("auth_access_token", token.clone());
    vars.insert("auth_session", token);
    vars.insert("user_type", if acc.ely { "mojang" } else { "legacy" }.to_string());
    vars.insert("version_type", vjson.kind.clone());
    vars.insert("user_properties", "{}".to_string());
    vars.insert("clientid", "0".to_string());
    vars.insert("auth_xuid", "0".to_string());
    vars.insert("natives_directory", natives_dir.to_string_lossy().to_string());
    vars.insert("launcher_name", "LiteLauncher".to_string());
    vars.insert("launcher_version", "0.1".to_string());
    vars.insert("classpath", classpath.join(sep));
    vars.insert("classpath_separator", sep.to_string());
    vars.insert("library_directory", base.join("libraries").to_string_lossy().to_string());

    let (jvm_args, game_args): (Vec<String>, Vec<String>) = if let Some(a) = &vjson.arguments {
        (collect_args(&a.jvm, &vars), collect_args(&a.game, &vars))
    } else {
        (
            ["-Djava.library.path=${natives_directory}", "-cp", "${classpath}"]
                .iter()
                .map(|s| subst(s, &vars))
                .collect(),
            vjson
                .minecraft_arguments
                .clone()
                .unwrap_or_default()
                .split_whitespace()
                .map(|s| subst(s, &vars))
                .collect(),
        )
    };

    // 7. Запуск
    shared.set("Запуск игры...");
    let log_dir = base.join("logs");
    fs::create_dir_all(&log_dir).map_err(|e| e.to_string())?;
    let log_path = log_dir.join("latest.log");
    let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;

    let mut cmd = Command::new(&java);
    cmd.arg(format!("-Xmx{}M", cfg.ram_mb));
    cmd.arg(format!("-Xms{}M", cfg.ram_mb.min(512)));
    if let Some(jar) = &authlib {
        cmd.arg(format!("-javaagent:{}=ely.by", jar.display()));
    }
    cmd.args(&jvm_args);
    cmd.arg(&vjson.main_class);
    cmd.args(&game_args);
    cmd.current_dir(&game_dir);
    cmd.stdout(Stdio::from(log));
    cmd.stderr(Stdio::from(log2));
    no_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Не удалось запустить Java ({}): {e}", java))?;

    // Если игра упала в первые секунды, сообщим об этом
    for _ in 0..25 {
        thread::sleep(Duration::from_millis(200));
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "Игра закрылась сразу (код {}). Подробности в логе: {}",
                status.code().unwrap_or(-1),
                log_path.display()
            ));
        }
    }
    Ok("Игра запущена".to_string())
}

// =====================================================================
//  Логотип (рисуется кодом, без картинок)
// =====================================================================

fn logo_rects() -> [(f32, f32, f32, f32); 3] {
    [
        (0.28, 0.22, 0.46, 0.78), // вертикаль L
        (0.28, 0.60, 0.74, 0.78), // низ L
        (0.58, 0.22, 0.74, 0.38), // пиксель
    ]
}

fn draw_logo(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same((size * 0.22) as u8), ACCENT);
    for (x0, y0, x1, y1) in logo_rects() {
        let r = egui::Rect::from_min_max(
            egui::pos2(rect.left() + x0 * size, rect.top() + y0 * size),
            egui::pos2(rect.left() + x1 * size, rect.top() + y1 * size),
        );
        p.rect_filled(r, CornerRadius::ZERO, Color32::BLACK);
    }
}

fn window_icon() -> egui::IconData {
    let n: u32 = 64;
    let mut rgba = vec![0u8; (n * n * 4) as usize];
    let radius = n as f32 * 0.22;
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = fx.clamp(radius, n as f32 - radius);
            let cy = fy.clamp(radius, n as f32 - radius);
            let inside = (fx - cx).powi(2) + (fy - cy).powi(2) <= radius * radius;
            if !inside {
                continue;
            }
            let (u, v) = (fx / n as f32, fy / n as f32);
            let black = logo_rects()
                .iter()
                .any(|&(x0, y0, x1, y1)| u >= x0 && u <= x1 && v >= y0 && v <= y1);
            let i = ((y * n + x) * 4) as usize;
            let c = if black { [0, 0, 0, 255] } else { [46, 204, 113, 255] };
            rgba[i..i + 4].copy_from_slice(&c);
        }
    }
    egui::IconData { rgba, width: n, height: n }
}

// =====================================================================
//  Интерфейс
// =====================================================================

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Play,
    Accounts,
    Mods,
    Settings,
}

struct LiteLauncher {
    tab: Tab,
    cfg: Config,
    saved: Config,
    state: Load,
    rx: Option<Receiver<Result<Manifest, String>>>,
    show_release: bool,
    show_snapshot: bool,
    show_old: bool,
    launch: Option<Arc<Shared>>,
    launch_msg: Option<Result<String, String>>,
    new_offline: String,
    ely_user: String,
    ely_pass: String,
    ely_rx: Option<Receiver<Result<Account, String>>>,
    acc_msg: Option<Result<String, String>>,
    mods: mods::ModsUi,
}

impl LiteLauncher {
    fn new(ctx: &egui::Context) -> Self {
        let cfg = Config::load();
        let mut app = Self {
            tab: Tab::Play,
            saved: cfg.clone(),
            cfg,
            state: Load::Loading,
            rx: None,
            show_release: true,
            show_snapshot: false,
            show_old: false,
            launch: None,
            launch_msg: None,
            new_offline: String::new(),
            ely_user: String::new(),
            ely_pass: String::new(),
            ely_rx: None,
            acc_msg: None,
            mods: mods::ModsUi::default(),
        };
        app.start_fetch(ctx);
        app
    }

    fn start_fetch(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(fetch_manifest());
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.state = Load::Loading;
    }

    fn poll_fetch(&mut self) {
        let got = self.rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(result) = got {
            self.rx = None;
            self.state = match result {
                Ok(m) => {
                    if self.cfg.version.is_empty() {
                        self.cfg.version = m.latest.release.clone();
                    }
                    Load::Done(m)
                }
                Err(e) => Load::Failed(e),
            };
        }
    }

    fn poll_launch(&mut self) {
        let (fin, refreshed) = match &self.launch {
            Some(s) => (
                s.finished.lock().unwrap().take(),
                s.refreshed.lock().unwrap().take(),
            ),
            None => (None, None),
        };
        if let Some(a) = refreshed {
            if let Some(x) = self.cfg.accounts.iter_mut().find(|x| x.ely && x.uuid == a.uuid) {
                *x = a;
            }
        }
        if let Some(r) = fin {
            self.launch_msg = Some(r);
            self.launch = None;
        }
    }

    fn poll_ely(&mut self) {
        let got = self.ely_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(res) = got {
            self.ely_rx = None;
            match res {
                Ok(acc) => {
                    let idx = match self
                        .cfg
                        .accounts
                        .iter()
                        .position(|x| x.ely && x.uuid == acc.uuid)
                    {
                        Some(i) => {
                            self.cfg.accounts[i] = acc.clone();
                            i
                        }
                        None => {
                            self.cfg.accounts.push(acc.clone());
                            self.cfg.accounts.len() - 1
                        }
                    };
                    self.cfg.selected = idx;
                    self.ely_pass.clear();
                    self.acc_msg = Some(Ok(format!("Вход выполнен: {}", acc.name)));
                }
                Err(e) => self.acc_msg = Some(Err(e)),
            }
        }
    }

    fn start_ely_login(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let user = self.ely_user.trim().to_string();
        let pass = self.ely_pass.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(ely_login(&user, &pass));
            ctx.request_repaint();
        });
        self.ely_rx = Some(rx);
        self.acc_msg = None;
    }

    fn start_launch(&mut self, ctx: &egui::Context, id: String, url: String) {
        let Some(acc) = self.cfg.accounts.get(self.cfg.selected).cloned() else {
            self.launch_msg = Some(Err("Добавьте аккаунт на вкладке «Аккаунты»".to_string()));
            return;
        };
        let shared = Arc::new(Shared::new());
        let sh = shared.clone();
        let cfg = self.cfg.clone();
        let ctx2 = ctx.clone();
        thread::spawn(move || {
            let res = run_launch(&cfg, &acc, &id, &url, &sh, &ctx2);
            *sh.finished.lock().unwrap() = Some(res);
            ctx2.request_repaint();
        });
        self.launch = Some(shared);
        self.launch_msg = None;
    }
}

fn setup_style(ctx: &egui::Context) {
    let mut v = Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.extreme_bg_color = SURFACE_HIGH;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, ON_ACCENT);

    let round = CornerRadius::same(10);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = round;
        w.bg_stroke = Stroke::NONE;
    }
    v.widgets.inactive.bg_fill = SURFACE_HIGH;
    v.widgets.inactive.weak_bg_fill = SURFACE_HIGH;
    v.widgets.hovered.bg_fill = HOVER;
    v.widgets.hovered.weak_bg_fill = HOVER;
    v.widgets.active.bg_fill = HOVER;
    v.widgets.active.weak_bg_fill = HOVER;
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 10.0);
        s.spacing.button_padding = egui::vec2(12.0, 7.0);
    });
}

impl eframe::App for LiteLauncher {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_fetch();
        self.poll_launch();
        self.poll_ely();

        if self.cfg.selected >= self.cfg.accounts.len() {
            self.cfg.selected = 0;
        }
        if self.cfg != self.saved {
            self.saved = self.cfg.clone();
            self.cfg.save();
        }
        if self.launch.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }

        egui::TopBottomPanel::top("nav")
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 12)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    draw_logo(ui, 26.0);
                    ui.label(RichText::new("LiteLauncher").size(18.0).color(ACCENT).strong());
                    ui.add_space(16.0);
                    for (tab, name) in [
                        (Tab::Play, "Играть"),
                        (Tab::Accounts, "Аккаунты"),
                        (Tab::Mods, "Моды"),
                        (Tab::Settings, "Настройки"),
                    ] {
                        ui.selectable_value(&mut self.tab, tab, RichText::new(name).size(14.0));
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 4)))
            .show(ctx, |ui| match self.tab {
                Tab::Play => self.play_tab(ui),
                Tab::Accounts => self.accounts_tab(ui),
                Tab::Mods => self.mods_tab(ui),
                Tab::Settings => self.settings_tab(ui),
            });
    }
}

impl LiteLauncher {
    fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) {
        Frame::new()
            .fill(SURFACE)
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui);
            });
    }

    fn play_tab(&mut self, ui: &mut egui::Ui) {
        let mut retry = false;
        let mut open_mods = false;
        let mut do_launch: Option<(String, String)> = None;

        let progress = self.launch.as_ref().map(|s| {
            let done = s.done.load(Ordering::Relaxed);
            let total = s.total.load(Ordering::Relaxed);
            let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            (s.status.lock().unwrap().clone(), done, total, frac)
        });
        let msg = self.launch_msg.clone();

        Self::card(ui, |ui| match &self.state {
            Load::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Загрузка списка версий...");
                });
            }
            Load::Failed(e) => {
                ui.label(RichText::new(format!("Не удалось загрузить версии: {e}")).color(ERROR));
                if ui.button("Повторить").clicked() {
                    retry = true;
                }
            }
            Load::Done(m) => {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.show_release, "Релизы");
                    ui.checkbox(&mut self.show_snapshot, "Снапшоты");
                    ui.checkbox(&mut self.show_old, "Старые");
                });

                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Версия Minecraft");
                        egui::ComboBox::from_id_salt("version")
                            .selected_text(self.cfg.version.clone())
                            .show_ui(ui, |ui| {
                                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                                    for v in &m.versions {
                                        let visible = match v.kind.as_str() {
                                            "release" => self.show_release,
                                            "snapshot" => self.show_snapshot,
                                            _ => self.show_old,
                                        };
                                        if visible {
                                            ui.selectable_value(
                                                &mut self.cfg.version,
                                                v.id.clone(),
                                                &v.id,
                                            );
                                        }
                                    }
                                });
                            });
                    });
                    ui.vertical(|ui| {
                        ui.label("Загрузчик");
                        let cur = match self.cfg.loader.as_str() {
                            "fabric" => "Fabric",
                            "forge" => "Forge",
                            _ => "Vanilla",
                        };
                        egui::ComboBox::from_id_salt("loader")
                            .selected_text(cur)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.cfg.loader, "vanilla".to_string(), "Vanilla");
                                ui.selectable_value(&mut self.cfg.loader, "fabric".to_string(), "Fabric");
                                ui.selectable_value(&mut self.cfg.loader, "forge".to_string(), "Forge");
                            });
                    });
                    ui.vertical(|ui| {
                        ui.label("Аккаунт");
                        let cur = self
                            .cfg
                            .accounts
                            .get(self.cfg.selected)
                            .map(|a| a.name.clone())
                            .unwrap_or_default();
                        egui::ComboBox::from_id_salt("account")
                            .selected_text(cur)
                            .show_ui(ui, |ui| {
                                for (i, a) in self.cfg.accounts.iter().enumerate() {
                                    let label = format!(
                                        "{}  ({})",
                                        a.name,
                                        if a.ely { "Ely.by" } else { "Offline" }
                                    );
                                    ui.selectable_value(&mut self.cfg.selected, i, label);
                                }
                            });
                    });
                });

                ui.label(
                    RichText::new(format!(
                        "Последний релиз: {}   Снапшот: {}",
                        m.latest.release, m.latest.snapshot
                    ))
                    .weak(),
                );
                if self.cfg.loader == "fabric" {
                    ui.label(
                        RichText::new(
                            "Fabric: отдельная папка для каждой версии. Большинству модов нужен Fabric API.",
                        )
                        .weak(),
                    );
                }
                if self.cfg.loader == "forge" {
                    ui.label(
                        RichText::new(
                            "Forge: версии с 1.12.2. Первый запуск дольше: устанавливается Forge и скачивается нужная Java.",
                        )
                        .weak(),
                    );
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let play = egui::Button::new(
                        RichText::new("Играть").size(16.0).color(ON_ACCENT).strong(),
                    )
                    .fill(ACCENT)
                    .corner_radius(CornerRadius::same(12))
                    .min_size(egui::vec2(140.0, 40.0));
                    if ui.add_enabled(progress.is_none(), play).clicked() {
                        do_launch = m
                            .versions
                            .iter()
                            .find(|v| v.id == self.cfg.version)
                            .map(|v| (v.id.clone(), v.url.clone()));
                    }
                    if ui.add(egui::Button::new("Папка модов").min_size(egui::vec2(0.0, 40.0))).clicked() {
                        open_mods = true;
                    }
                });

                if let Some((status, done, total, frac)) = &progress {
                    if *total > 0 {
                        ui.label(format!("{status} {done}/{total}"));
                    } else {
                        ui.label(status.clone());
                    }
                    ui.add(egui::ProgressBar::new(*frac).fill(ACCENT).desired_height(8.0));
                }
                if let Some(Ok(t)) = &msg {
                    ui.label(RichText::new(t).color(ACCENT));
                }
                if let Some(Err(e)) = &msg {
                    ui.label(RichText::new(e).color(ERROR));
                }
            }
        });

        if retry {
            let ctx = ui.ctx().clone();
            self.start_fetch(&ctx);
        }
        if open_mods {
            open_mods_folder(&self.cfg);
        }
        if let Some((id, url)) = do_launch {
            let ctx = ui.ctx().clone();
            self.start_launch(&ctx, id, url);
        }
    }

    fn accounts_tab(&mut self, ui: &mut egui::Ui) {
        let mut remove: Option<usize> = None;
        let mut add_offline = false;
        let mut do_login = false;
        let busy = self.ely_rx.is_some();
        let msg = self.acc_msg.clone();

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            Self::card(ui, |ui| {
                ui.label(RichText::new("Ваши аккаунты").strong());
                for (i, a) in self.cfg.accounts.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let label = format!(
                            "{}  ·  {}",
                            a.name,
                            if a.ely { "Ely.by" } else { "Offline" }
                        );
                        ui.selectable_value(&mut self.cfg.selected, i, label);
                        if ui.small_button("Удалить").clicked() {
                            remove = Some(i);
                        }
                    });
                }
            });

            ui.add_space(6.0);
            Self::card(ui, |ui| {
                ui.label(RichText::new("Добавить offline-ник").strong());
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_offline)
                            .hint_text("Ник")
                            .desired_width(180.0),
                    );
                    if ui.button("Добавить").clicked() {
                        add_offline = true;
                    }
                });
            });

            ui.add_space(6.0);
            Self::card(ui, |ui| {
                ui.label(RichText::new("Войти через Ely.by").strong());
                ui.add(
                    egui::TextEdit::singleline(&mut self.ely_user)
                        .hint_text("Ник или e-mail")
                        .desired_width(240.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.ely_pass)
                        .password(true)
                        .hint_text("Пароль (с 2FA: пароль:код)")
                        .desired_width(240.0),
                );
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Войти")).clicked() {
                        do_login = true;
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                match &msg {
                    Some(Ok(t)) => {
                        ui.label(RichText::new(t).color(ACCENT));
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(ERROR));
                    }
                    None => {}
                }
            });
        });

        if let Some(i) = remove {
            if self.cfg.accounts.len() > 1 {
                self.cfg.accounts.remove(i);
                if self.cfg.selected >= self.cfg.accounts.len() {
                    self.cfg.selected = self.cfg.accounts.len() - 1;
                }
                self.acc_msg = None;
            } else {
                self.acc_msg = Some(Err("Должен остаться хотя бы один аккаунт".to_string()));
            }
        }
        if add_offline {
            let n = self.new_offline.trim().to_string();
            if !valid_nick(&n) {
                self.acc_msg = Some(Err("Ник: 3-16 символов, латиница, цифры и _".to_string()));
            } else if self.cfg.accounts.iter().any(|a| !a.ely && a.name == n) {
                self.acc_msg = Some(Err("Такой ник уже есть".to_string()));
            } else {
                self.cfg.accounts.push(Account::offline(&n));
                self.cfg.selected = self.cfg.accounts.len() - 1;
                self.new_offline.clear();
                self.acc_msg = Some(Ok(format!("Добавлен ник {n}")));
            }
        }
        if do_login {
            let ctx = ui.ctx().clone();
            self.start_ely_login(&ctx);
        }
    }

    fn mods_tab(&mut self, ui: &mut egui::Ui) {
        let loader = self.cfg.loader.clone();
        let version = self.cfg.version.clone();
        self.mods.show(ui, &loader, &version);
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        Self::card(ui, |ui| {
            ui.label("Оперативная память");
            ui.add(
                egui::Slider::new(&mut self.cfg.ram_mb, 1024..=16384)
                    .step_by(512.0)
                    .suffix(" МБ"),
            );
            ui.checkbox(
                &mut self.cfg.auto_java,
                "Автоматически подбирать и скачивать нужную Java",
            );
            ui.add_enabled_ui(!self.cfg.auto_java, |ui| {
                ui.label("Java (команда или полный путь)");
                ui.text_edit_singleline(&mut self.cfg.java_path);
            });
            ui.label(
                RichText::new(format!("Папка лаунчера: {}", base_dir().display())).weak(),
            );
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([700.0, 480.0])
            .with_min_inner_size([640.0, 440.0])
            .with_icon(window_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "LiteLauncher",
        options,
        Box::new(|cc| {
            setup_style(&cc.egui_ctx);
            Ok(Box::new(LiteLauncher::new(&cc.egui_ctx)))
        }),
    )
}