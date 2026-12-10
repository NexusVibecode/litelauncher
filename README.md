<p align="center">
  <img src="docs/logo.png" width="96" alt="LiteLauncher logo">
</p>

<h1 align="center">LiteLauncher</h1>

<p align="center">
  Сверхлёгкий лаунчер Minecraft на Rust: один файл около 4 МБ, без установки.<br>
  Ultra-light Minecraft launcher written in Rust: a single ~4 MB file, no installer.
</p>

**Языки / Languages:** [Русский](#русский) · [English](#english)

---

## Русский

### Возможности
- **Новые версии появляются сами**: список версий загружается у Mojang при каждом запуске, обновлять лаунчер не нужно
- **Vanilla, Fabric и Forge** (Forge с версии 1.12.2)
- **Автоматическая Java**: лаунчер сам скачивает нужную версию Java (8, 17, 21...) под выбранную версию игры (Windows)
- **Несколько аккаунтов**: offline-ники и **Ely.by** (со скинами), быстрое переключение
- **Моды в один клик** через [Modrinth](https://modrinth.com): поиск, установка вместе с зависимостями, быстрая установка Fabric API, Sodium и Iris
- Настройка оперативной памяти и пути к Java
- Тёмный минималистичный интерфейс

### Скачать
Готовый `litelauncher.exe` лежит в разделе [Releases](../../releases). Скачайте и запустите: установка не нужна, Java ставить вручную тоже не нужно.

### Где хранятся данные
Всё лежит в `%APPDATA%\.litelauncher`:

| Папка / файл | Что это |
|---|---|
| `game\` | мир и настройки для Vanilla |
| `instances\` | отдельные папки для Fabric и Forge (по одной на версию), здесь же `mods\` |
| `runtime\` | скачанные версии Java |
| `logs\latest.log` | лог последнего запуска игры |
| `config.json` | настройки и аккаунты |

### Сборка из исходников
1. Установите [Rust](https://rustup.rs) и Visual Studio Build Tools (компонент «Разработка классических приложений на C++»).
2. Выполните:
   ```
   cargo build --release
   ```
3. Готовый файл: `target/release/litelauncher.exe`.

### Ограничения
- Нет входа через аккаунт Microsoft (только offline и Ely.by)
- Автозагрузка Java и протестированная работа только в Windows
- Моды ищутся только для Fabric и Forge, обновление модов делается вручную
- Forge 1.12.2 экспериментальный

### Безопасность
Токены Ely.by хранятся в `config.json` открытым текстом (как у многих лаунчеров). Не отправляйте этот файл другим людям. Пароль нигде не сохраняется.

### Благодарности
[egui](https://github.com/emilk/egui), [Mojang](https://www.minecraft.net), [Fabric](https://fabricmc.net), [Forge](https://minecraftforge.net), [Ely.by](https://ely.by) и [authlib-injector](https://github.com/yushijinhun/authlib-injector), [Modrinth](https://modrinth.com), [Adoptium Temurin](https://adoptium.net).

### Отказ от ответственности
LiteLauncher — неофициальный проект. Он не одобрен Mojang или Microsoft и не связан с ними. Minecraft является торговой маркой Mojang Synergies AB. Лаунчер не содержит файлов игры: всё скачивается с официальных серверов Mojang, Fabric, Forge, Modrinth и Adoptium.

---

## English

### Features
- **New versions show up automatically**: the version list is fetched from Mojang on every start, no launcher update needed
- **Vanilla, Fabric and Forge** (Forge from 1.12.2)
- **Automatic Java**: the launcher downloads the right Java (8, 17, 21...) for the selected game version (Windows)
- **Multiple accounts**: offline nicknames and **Ely.by** (with skins), quick switching
- **One-click mods** via [Modrinth](https://modrinth.com): search, install with dependencies, quick install of Fabric API, Sodium and Iris
- RAM and Java path settings
- Dark minimalist UI

### Download
Get the ready-made `litelauncher.exe` from [Releases](../../releases). Just run it: no installer and no manual Java setup.

### Where data is stored
Everything lives in `%APPDATA%\.litelauncher`: `game\` (Vanilla), `instances\` (Fabric/Forge, one folder per version, including `mods\`), `runtime\` (downloaded Java), `logs\latest.log`, `config.json`.

### Build from source
1. Install [Rust](https://rustup.rs) and Visual Studio Build Tools (Desktop development with C++).
2. Run:
   ```
   cargo build --release
   ```
3. The binary is `target/release/litelauncher.exe`.

### Limitations
- No Microsoft account login (offline and Ely.by only)
- Automatic Java download and testing are Windows-only
- Mod search covers Fabric and Forge only; updating mods is manual
- Forge 1.12.2 is experimental

### Security
Ely.by tokens are stored in `config.json` in plain text (like many launchers do). Do not share this file. Your password is never saved.

### Disclaimer
LiteLauncher is an unofficial project. It is not approved by or associated with Mojang or Microsoft. Minecraft is a trademark of Mojang Synergies AB. The launcher contains no game files: everything is downloaded from the official Mojang, Fabric, Forge, Modrinth and Adoptium servers.

### License
[MIT](LICENSE)
