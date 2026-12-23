// The UI lives in ../web (plain HTML/JS). Rust provides the window, the native dialog / file-system
// plugins that web/app.js uses through window.__TAURI__, and a few small commands for folders and
// note files (hidden-file filtering needs the Windows file attributes, which JS cannot see).

// git support (pull / commit / push, .todo-git.cfg): the same code as the terminal app
#[cfg(not(target_os = "android"))]
#[path = "../../cli/src/git.rs"]
mod git;

// WebDAV storage + keyring credentials: the same code as the terminal app
#[path = "../../cli/src/webdav.rs"]
mod webdav;
// local .zip backup: the same code as the terminal app
#[path = "../../cli/src/backup.rs"]
mod backup;
// optional AES-256-GCM encryption of lists, notes and the WebDAV cache: the same code as the terminal app
#[path = "../../cli/src/crypt.rs"]
mod crypt;
// offline cache for WebDAV files (pending changes are synced when the server is back)
#[path = "../../cli/src/davcache.rs"]
mod davcache;
#[path = "../../cli/src/merge.rs"]
mod merge;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `~/.todo.txt/todo.cfg` (shared with the CLI); an old `~/.config/todo.cfg` is copied there once.
#[tauri::command]
fn cfg_path() -> String {
    let new = home_dir().join(".todo.txt").join("todo.cfg");
    if !new.exists() {
        let old = home_dir().join(".config").join("todo.cfg");
        let _ = fs::create_dir_all(home_dir().join(".todo.txt"));
        if old.exists() {
            let _ = fs::copy(&old, &new);
        }
    }
    new.to_string_lossy().replace('\\', "/")
}

/// Dot files and (on Windows) files with the "hidden" attribute.
fn is_hidden(name: &str, meta: &fs::Metadata) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x2 != 0 {
            return true;
        }
    }
    let _ = meta;
    false
}

/// Names referenced as `note:NAME` in the given text.
fn note_refs(text: &str, out: &mut HashSet<String>) {
    for word in text.split_whitespace() {
        if let Some(n) = word.strip_prefix("note:") {
            out.insert(n.to_lowercase());
        }
    }
}

/// The visible `*.txt` files of a folder, sorted; files that are the note file of a task are left out.
#[tauri::command]
fn list_txt_files(dir: String) -> Result<Vec<String>, String> {
    let mut files: Vec<(String, String)> = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() || is_hidden(&name, &meta) || !name.to_lowercase().ends_with(".txt") {
            continue;
        }
        let text = crypt::open_quiet(&fs::read_to_string(entry.path()).unwrap_or_default());
        files.push((name, text));
    }
    let mut refs = HashSet::new();
    for (_, text) in &files {
        note_refs(text, &mut refs);
    }
    let mut names: Vec<String> = files
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| !refs.contains(&n[..n.len() - 4].to_lowercase()))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    Ok(names)
}

/// A note / image file of a list: `<root>/.todo.txt/<sub>/FILE` when the root has a `.todo.txt` folder, else `<folder>/<sub>/FILE`
/// (folder mode, old layout), else `~/.todo.txt/<sub>/FILE`. Root = the todo folder (folder mode) or the folder of the list file.
/// A file that still lives in the old place is found there.
fn data_file(folder: &Option<String>, dir: &Option<String>, sub: &str, file: &str) -> PathBuf {
    let folder_p = folder.as_deref().filter(|f| !f.is_empty()).map(Path::new);
    let dir_p = dir.as_deref().filter(|d| !d.is_empty()).map(Path::new);
    let root: Option<&Path> = folder_p.or_else(|| dir_p.filter(|d| crypt::has_todo_dir(d)));
    let p = crypt::data_dir(root, true, sub).join(file);
    if !p.exists() {
        if let Some(r) = root.filter(|r| crypt::has_todo_dir(r)) {
            let old = r.join(sub).join(file);
            if old.exists() {
                return old;
            }
        }
    }
    p
}

fn note_path(folder: &Option<String>, dir: &Option<String>, name: &str) -> Result<PathBuf, String> {
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !ok {
        return Err(format!("invalid note name '{name}'"));
    }
    Ok(data_file(folder, dir, "notes", &format!("{name}.txt")))
}

#[tauri::command]
fn read_note(folder: Option<String>, dir: Option<String>, name: String) -> Result<String, String> {
    let p = note_path(&folder, &dir, &name)?;
    match fs::read_to_string(&p) {
        Ok(t) => crypt::open(&t).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
fn write_note(folder: Option<String>, dir: Option<String>, name: String, text: String) -> Result<(), String> {
    let p = note_path(&folder, &dir, &name)?;
    if text.is_empty() && !Path::new(&p).exists() {
        return Ok(()); // nothing to store
    }
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = crypt::seal_for_path(&p, &text).map_err(|e| e.to_string())?;
    fs::write(&p, text).map_err(|e| e.to_string())
}

/// Pasted images (FILE = name with a picture extension), see `data_file`.
fn image_path(folder: &Option<String>, dir: &Option<String>, name: &str) -> Result<PathBuf, String> {
    let ext_ok = name.rsplit_once('.').is_some_and(|(_, e)| matches!(e.to_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"));
    let ok = ext_ok && !name.starts_with('.') && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !ok {
        return Err(format!("invalid image name '{name}'"));
    }
    Ok(data_file(folder, dir, "images", name))
}

#[tauri::command]
fn write_image(folder: Option<String>, dir: Option<String>, name: String, data: Vec<u8>) -> Result<(), String> {
    let p = image_path(&folder, &dir, &name)?;
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let data = crypt::seal_bytes_for_path(&p, &data).map_err(|e| e.to_string())?;
    fs::write(&p, data).map_err(|e| e.to_string())
}

#[tauri::command]
fn read_image(folder: Option<String>, dir: Option<String>, name: String) -> Result<Vec<u8>, String> {
    crypt::read_file_auto(&image_path(&folder, &dir, &name)?).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_image(folder: Option<String>, dir: Option<String>, name: String) -> Result<(), String> {
    let p = image_path(&folder, &dir, &name)?;
    match fs::remove_file(&p) {
        Ok(()) => {
            if let Some(dir) = p.parent() {
                let _ = fs::remove_dir(dir); // only if empty
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

// Android: the themes are compiled in (bundled resource files cannot be read there); empty elsewhere
include!(concat!(env!("OUT_DIR"), "/embedded_themes.rs"));

/// Own themes: `~/.todo.txt/themes/NAME.css` -> [(NAME, css)].
#[tauri::command]
fn list_user_themes(app: tauri::AppHandle) -> Vec<(String, String)> {
    use tauri::Manager;
    // bundled themes (installer resources / `themes` next to the exe, portable) first, then ~/.todo.txt/themes overrides them by name
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(r) = app.path().resource_dir() {
        dirs.push(r.join("themes"));
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("themes"))) {
        dirs.push(d);
    }
    dirs.push(home_dir().join(".todo.txt").join("themes"));
    let mut map = std::collections::BTreeMap::new();
    for (name, css) in EMBEDDED_THEMES {
        map.insert((*name).to_string(), (*css).to_string());
    }
    for dir in dirs {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("css")) {
                    if let (Some(stem), Ok(css)) = (p.file_stem(), fs::read_to_string(&p)) {
                        map.insert(stem.to_string_lossy().into_owned(), css);
                    }
                }
            }
        }
    }
    map.into_iter().collect()
}

/// Write built-in themes (`[(NAME, css)]`) to `~/.todo.txt/themes/NAME.css`; existing files are kept. Returns (written, kept).
#[tauri::command]
fn export_themes(files: Vec<(String, String)>) -> Result<(usize, usize), String> {
    let dir = home_dir().join(".todo.txt").join("themes");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (mut written, mut kept) = (0, 0);
    for (name, css) in files {
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
            continue;
        }
        let p = dir.join(format!("{name}.css"));
        if p.exists() {
            kept += 1;
        } else {
            fs::write(&p, css).map_err(|e| e.to_string())?;
            written += 1;
        }
    }
    Ok((written, kept))
}

#[tauri::command]
fn delete_note(folder: Option<String>, dir: Option<String>, name: String) -> Result<(), String> {
    let p = note_path(&folder, &dir, &name)?;
    match fs::remove_file(&p) {
        Ok(()) => {
            if let Some(dir) = p.parent() {
                let _ = fs::remove_dir(dir); // only if empty
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

// ---------------------------------------------------------------- version + git

/// "0.1.12 (a1b2c3d)": VERSION file + commit hash at build time (see build.ps1).
#[tauri::command]
fn app_version() -> String {
    env!("TODO_VERSION_FULL").to_string()
}

/// git2 calls block, so they run on a worker thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct BackupResult {
    path: String,
    files: usize,
}

/// Local backup as a .zip: `dest` = the file to write, None = a new file in the backup folder (see cli/src/backup.rs).
#[tauri::command]
async fn backup_create(todo: String, folder: Option<String>, dest: Option<String>) -> Result<BackupResult, String> {
    blocking(move || {
        let folder = folder.filter(|f| !f.is_empty());
        let (p, n) = backup::create(Path::new(&todo), folder.as_deref().map(Path::new), dest.as_deref().map(Path::new)).map_err(|e| e.to_string())?;
        Ok(BackupResult { path: p.to_string_lossy().into_owned(), files: n })
    })
    .await?
}

/// Does archiving make a backup first?
#[tauri::command]
fn backup_on_archive() -> bool {
    backup::archive_backup_enabled()
}

// ---------- known files: kind (cloud / git / local), encryption state, per-folder policy (.todotxt.cfg) ----------

#[derive(serde::Serialize)]
struct FileInfo {
    path: String,
    /// "cloud" (WebDAV) | "git" (the folder is a git repository) | "local"
    kind: &'static str,
    /// Is the list stored encrypted? None = unknown (nothing cached for a remote list) or the file does not exist.
    encrypted: Option<bool>,
    exists: bool,
    /// WebDAV lists always; a local list once its folder has a `.todo.txt`.
    known: bool,
}

#[tauri::command]
async fn file_info(paths: Vec<String>) -> Result<Vec<FileInfo>, String> {
    blocking(move || {
        paths
            .into_iter()
            .map(|p| {
                if webdav::is_remote(&p) {
                    let enc = davcache::cached_encrypted(&p);
                    return FileInfo { path: p, kind: "cloud", encrypted: enc, exists: true, known: true };
                }
                let path = Path::new(&p);
                let git = path.parent().is_some_and(|d| d.join(".git").exists());
                FileInfo { kind: if git { "git" } else { "local" }, encrypted: crypt::file_state(path), exists: path.exists(), known: path.parent().is_some_and(crypt::has_todo_dir), path: p }
            })
            .collect()
    })
    .await
}

/// What the folder policy says about a list (None = no policy: the global setting decides): used to pre-select the answer when
/// a new file is created.
#[tauri::command]
async fn crypt_policy_for(path: String, entry: Option<String>) -> Result<Option<bool>, String> {
    blocking(move || -> Result<Option<bool>, String> {
        if webdav::is_remote(&path) {
            let s = server(entry.as_deref().ok_or("no WebDAV server")?)?;
            return Ok(webdav::remote_want(&s, &path));
        }
        Ok(crypt::policy_for_path(Path::new(&path)))
    })
    .await?
}

/// Record whether one list is encrypted (an exception in the `.todotxt.cfg` of its folder, or the default of a new folder).
/// `convert`: also rewrite an existing local file now (needs the password); a remote list is written again by the page.
#[tauri::command]
async fn crypt_set_file(path: String, entry: Option<String>, encrypt: bool, convert: bool) -> Result<(), String> {
    blocking(move || -> Result<(), String> {
        let e = |e: crypt::Error| e.to_string();
        if webdav::is_remote(&path) {
            let s = server(entry.as_deref().ok_or("no WebDAV server")?)?;
            return webdav::set_remote_file_policy(&s, &path, encrypt).map_err(|e| e.to_string());
        }
        let p = Path::new(&path);
        if convert && p.exists() {
            let needs_pw = encrypt || crypt::file_state(p) == Some(true);
            let pw = if needs_pw { Some(crypt::resolve_password().map_err(e)?) } else { None };
            crypt::set_file_policy(p, encrypt).map_err(|e| e.to_string())?;
            crypt::convert_file(p, pw.as_deref(), if encrypt { pw.as_deref() } else { None }).map_err(e)?;
        } else {
            crypt::set_file_policy(p, encrypt).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await?
}

/// Set the default of a whole folder (local path or WebDAV folder URL) and drop its exceptions.
#[tauri::command]
async fn crypt_set_dir(dir: String, entry: Option<String>, encrypt: bool) -> Result<(), String> {
    blocking(move || -> Result<(), String> {
        if webdav::is_remote(&dir) {
            let s = server(entry.as_deref().ok_or("no WebDAV server")?)?;
            let mut p = webdav::remote_policy(&s, &dir);
            p.set_default(encrypt);
            return webdav::write_remote_policy(&s, &dir, &p).map_err(|e| e.to_string());
        }
        crypt::set_dir_policy(Path::new(&dir), encrypt).map_err(|e| e.to_string())
    })
    .await?
}

#[derive(serde::Serialize)]
struct FolderInfo {
    dir: String,
    /// "cloud" | "git" | "local"
    kind: &'static str,
    /// The `encrypt=` default of the folder (None = not set).
    default: Option<bool>,
    plain: Vec<String>,
    encrypted: Vec<String>,
}

/// The known folders among `dirs` (pairs: folder path or WebDAV folder URL, WebDAV server entry): those that have a hidden
/// `.todo.txt` folder with a config.
#[tauri::command]
async fn folders_info(dirs: Vec<(String, Option<String>)>) -> Result<Vec<FolderInfo>, String> {
    blocking(move || {
        let mut out: Vec<FolderInfo> = Vec::new();
        for (d, entry) in dirs {
            if out.iter().any(|f| f.dir == d) {
                continue;
            }
            if webdav::is_remote(&d) {
                let Some(s) = entry.as_deref().and_then(|e| server(e).ok()) else { continue };
                if !webdav::remote_has_config(&s, &d) {
                    continue;
                }
                let p = webdav::remote_policy(&s, &d);
                out.push(FolderInfo { dir: d, kind: "cloud", default: p.default, plain: p.plain, encrypted: p.encrypted });
            } else {
                let path = Path::new(&d);
                if !crypt::has_todo_dir(path) {
                    continue;
                }
                let p = crypt::policy_of_dir(path);
                let git = path.join(".git").exists();
                out.push(FolderInfo { dir: d, kind: if git { "git" } else { "local" }, default: p.default, plain: p.plain, encrypted: p.encrypted });
            }
        }
        out
    })
    .await
}

/// "Remember this folder": create the hidden `.todo.txt` folder (with its config) in a local folder or on the server.
#[tauri::command]
async fn remember_folder(dir: String, entry: Option<String>) -> Result<(), String> {
    blocking(move || -> Result<(), String> {
        if webdav::is_remote(&dir) {
            let s = server(entry.as_deref().ok_or("no WebDAV server")?)?;
            let p = webdav::remote_policy(&s, &dir);
            return webdav::write_remote_policy(&s, &dir, &p).map_err(|e| e.to_string());
        }
        crypt::ensure_todo_dir(Path::new(&dir)).map_err(|e| e.to_string())
    })
    .await?
}

/// Where notes / images of a list on a WebDAV server live (`.todo.txt/<sub>/` when the folder is a known folder).
#[tauri::command]
async fn webdav_data_dir(entry: String, url: String, sub: String) -> Result<String, String> {
    blocking(move || -> Result<String, String> {
        let s = server(&entry)?;
        Ok(webdav::remote_data_dir(&s, &webdav::parent(&url), &sub))
    })
    .await?
}

// ---------- encryption (AES-256-GCM, see cli/src/crypt.rs) ----------

/// Text file of a todo list / note: decrypted when it is encrypted. Errors containing "password required" /
/// "wrong password" make the UI ask for the password.
#[tauri::command]
async fn read_text(path: String) -> Result<String, String> {
    blocking(move || {
        let t = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        crypt::open(&t).map_err(|e| e.to_string())
    })
    .await?
}

/// Write a todo list: encrypted when encryption is switched on.
#[tauri::command]
async fn write_text(path: String, text: String) -> Result<(), String> {
    blocking(move || {
        let out = crypt::seal_for_path(Path::new(&path), &text).map_err(|e| e.to_string())?;
        fs::write(&path, out).map_err(|e| e.to_string())
    })
    .await?
}

#[derive(serde::Serialize)]
struct CryptStatus {
    enabled: bool,
    /// A password is known in this session (the encrypted files can be opened).
    unlocked: bool,
    /// The password is kept in the OS keyring.
    stored: bool,
    /// Windows Hello is requested before the stored password is used.
    hello: bool,
    /// Windows Hello / a biometric check exists on this computer.
    hello_available: bool,
}

#[tauri::command]
async fn crypt_status() -> Result<CryptStatus, String> {
    blocking(|| CryptStatus {
        enabled: crypt::enabled(),
        unlocked: crypt::has_session(),
        stored: crypt::has_stored_password(),
        hello: crypt::hello_enabled(),
        hello_available: crypt::hello_available(),
    })
    .await
}

/// Unlock: with `password` use it for this session (it is verified by reading the file afterwards), without it take
/// the keyring password (after Windows Hello when switched on) or `TODO_PASSWORD`.
#[tauri::command]
async fn crypt_unlock(password: Option<String>) -> Result<(), String> {
    blocking(move || match password {
        Some(p) if !p.is_empty() => {
            crypt::set_session(Some(p));
            Ok(())
        }
        _ => crypt::unlock().map_err(|e| e.to_string()),
    })
    .await?
}

/// Keep the session password in the OS keyring (call after it was verified).
#[tauri::command]
async fn crypt_remember() -> Result<(), String> {
    blocking(|| {
        let p = crypt::session_password().ok_or("no password to store")?;
        crypt::store_password(&p)
    })
    .await?
}

/// Remove the password from the keyring (the session password stays until it is locked).
#[tauri::command]
async fn crypt_forget() -> Result<(), String> {
    blocking(crypt::forget_stored_password)
    .await?
}

/// Forget the password in memory only (the next access asks again / uses the keyring).
#[tauri::command]
fn crypt_lock() {
    crypt::set_session(None);
}

/// Windows Hello: ask the user to verify now (true = verified).
#[tauri::command]
async fn crypt_verify() -> Result<bool, String> {
    blocking(|| crypt::verify_user("Confirm it is you")).await?
}

/// Switch encryption on/off for what is written from now on (the config file is written by the page).
#[tauri::command]
fn crypt_set_enabled(on: bool) {
    crypt::set_enabled_override(Some(on));
}

/// Re-write local files: decrypt with the session password, then encrypt with `new_password` (None = leave plain).
/// With `folder` the whole folder (lists + notes) is converted, else `files` (+ the single-file notes).
/// Returns the number of changed files.
#[tauri::command]
async fn crypt_convert(folder: Option<String>, files: Vec<String>, encrypt: bool, new_password: Option<String>) -> Result<usize, String> {
    blocking(move || -> Result<usize, String> {
        let old = crypt::session_password();
        let new_owned = if encrypt { new_password.or_else(crypt::session_password) } else { None };
        let new = new_owned.as_deref();
        let e = |e: crypt::Error| e.to_string();
        let mut n = 0;
        match folder.as_deref().filter(|f| !f.is_empty()) {
            Some(d) => n += crypt::convert_dir(Path::new(d), old.as_deref(), new).map_err(e)?,
            None => {
                for f in &files {
                    let p = Path::new(f);
                    if p.exists() && crypt::convert_file(p, old.as_deref(), new).map_err(e)? {
                        n += 1;
                    }
                }
                for f in &files {
                    if let Some(d) = Path::new(f).parent().filter(|d| crypt::has_todo_dir(d)) {
                        let t = crypt::todo_dir(d);
                        n += crypt::convert_flat(&t.join("notes"), old.as_deref(), new).map_err(e)? + crypt::convert_images(&t.join("images"), old.as_deref(), new).map_err(e)?;
                    }
                }
                n += crypt::convert_flat(&home_dir().join(".todo.txt").join("notes"), old.as_deref(), new).map_err(e)?;
                n += crypt::convert_images(&home_dir().join(".todo.txt").join("images"), old.as_deref(), new).map_err(e)?;
            }
        }
        if let Some(p) = new {
            crypt::set_session(Some(p.to_string()));
            if crypt::has_stored_password() {
                let _ = crypt::store_password(p); // keep the keyring in step with a changed password
            }
        }
        Ok(n)
    })
    .await?
}


#[cfg(not(target_os = "android"))]
mod gitcmds {
    use super::*;
    #[derive(serde::Serialize)]
    pub struct GitInfo {
        /// The folder is a git repository.
        repo: bool,
        /// `.todo-git.cfg` exists (without it no automatic git action happens).
        configured: bool,
        enabled: bool,
        auto: bool,
        pull: bool,
        commit: bool,
        push: bool,
    }

    fn git_info_of(dir: &str) -> GitInfo {
        let d = Path::new(dir);
        let repo = d.join(".git").exists();
        match git::GitCfg::load(d) {
            Some(c) => GitInfo { repo, configured: true, enabled: c.enabled, auto: c.auto, pull: c.pull, commit: c.commit, push: c.push },
            None => GitInfo { repo, configured: false, enabled: false, auto: false, pull: false, commit: false, push: false },
        }
    }

    #[tauri::command]
    pub async fn git_info(dir: String) -> Result<GitInfo, String> {
        blocking(move || git_info_of(&dir)).await
    }

    /// Change one setting of `.todo-git.cfg` (enabled, auto, pull, commit, push).
    #[tauri::command]
    pub async fn git_set(dir: String, key: String, on: bool) -> Result<GitInfo, String> {
        blocking(move || {
            let d = Path::new(&dir);
            let mut c = git::GitCfg::load(d).ok_or("no .todo-git.cfg: initialize git first")?;
            c.set(&key, on)?;
            c.save(d).map_err(|e| e.to_string())?;
            Ok::<GitInfo, String>(git_info_of(&dir))
        })
        .await?
    }

    /// Branch, current commit and working-tree state for the status bar (None: not a repository).
    #[tauri::command]
    pub async fn git_status(dir: String) -> Result<Option<GitStatus>, String> {
        blocking(move || {
            git::status(Path::new(&dir)).map(|s| GitStatus {
                label: s.label(),
                summary: s.summary,
                branch: s.branch,
                commit: s.commit,
                changed: s.changed,
                ahead: s.ahead,
                behind: s.behind,
            })
        })
        .await
    }

    #[derive(serde::Serialize)]
    pub struct GitStatus {
        /// Ready-made text for the status bar (same as the terminal app).
        label: String,
        summary: String,
        branch: String,
        commit: String,
        changed: usize,
        ahead: usize,
        behind: usize,
    }

    #[tauri::command]
    pub async fn git_init(dir: String) -> Result<String, String> {
        blocking(move || git::init(Path::new(&dir))).await?
    }

    /// Folder opened / app started: pull first (only with .todo-git.cfg: enabled, auto, pull).
    #[tauri::command]
    pub async fn git_start(dir: String) -> Result<String, String> {
        blocking(move || git::auto_start(Path::new(&dir), false)).await?
    }

    /// A file was saved: commit and push (in the background) as configured.
    #[tauri::command]
    pub async fn git_changed(dir: String, name: String) -> Result<String, String> {
        blocking(move || git::auto_change(Path::new(&dir), &format!("todo: update {name}"), true, false)).await?
    }

    #[tauri::command]
    pub async fn git_sync(dir: String) -> Result<String, String> {
        blocking(move || git::sync(Path::new(&dir), false)).await?
    }

    /// Outcome of the last background push, once.
    #[tauri::command]
    pub fn git_result() -> Option<String> {
        git::take_result()
    }

}

// ---------------------------------------------------------------- WebDAV
// `entry` is the server as configured (`USER@URL`, config key `webdav=`); the password only ever lives in the keyring.

fn server(entry: &str) -> Result<webdav::Server, String> {
    webdav::Server::parse(entry).ok_or_else(|| format!("invalid server '{entry}' (USER@URL)"))
}

/// Store the password in the keyring and check that the server accepts the login.
#[tauri::command]
async fn webdav_login(entry: String, password: String) -> Result<(), String> {
    blocking(move || {
        let s = server(&entry)?;
        webdav::cred::set(&s, &password)?;
        if let Err(e) = webdav::list(&s, &s.url) {
            let _ = webdav::cred::delete(&s);
            return Err(format!("login failed: {e}"));
        }
        Ok(())
    })
    .await?
}

#[tauri::command]
async fn webdav_logout(entry: String) -> Result<(), String> {
    blocking(move || webdav::cred::delete(&server(&entry)?)).await?
}

#[tauri::command]
async fn webdav_has_password(entry: String) -> Result<bool, String> {
    blocking(move || server(&entry).map(|s| webdav::cred::exists(&s))).await?
}

#[derive(serde::Serialize)]
struct DavEntry {
    name: String,
    url: String,
    is_dir: bool,
    size: u64,
}

#[tauri::command]
async fn webdav_list(entry: String, url: String) -> Result<Vec<DavEntry>, String> {
    blocking(move || {
        let s = server(&entry)?;
        Ok::<_, String>(
            webdav::list(&s, &url)?
                .into_iter()
                .map(|e| DavEntry { name: e.name, url: e.url, is_dir: e.is_dir, size: e.size })
                .collect(),
        )
    })
    .await?
}

#[derive(serde::Serialize)]
struct DavFile {
    text: String,
    etag: Option<String>,
    /// The file does not exist yet (it is created on the first save).
    missing: bool,
    /// The server is not reachable: this is the cached / pending local version.
    offline: bool,
}

#[derive(serde::Serialize)]
struct DavPut {
    etag: Option<String>,
    /// Kept locally, will be synced when the server is back.
    offline: bool,
    /// The server had changed meanwhile: the merged text that is now on the server.
    merged: Option<String>,
}

#[derive(serde::Serialize)]
struct DavState {
    offline: bool,
    /// Pending offline changes (lines removed, lines added), if any.
    pending: Option<(usize, usize)>,
}

/// Is the fast local cache mode on (`davcache=` in todo.cfg)?
#[tauri::command]
fn webdav_cache_active() -> bool {
    davcache::active()
}

#[tauri::command]
async fn webdav_state(url: String) -> Result<DavState, String> {
    blocking(move || DavState { offline: davcache::is_offline(), pending: davcache::pending_changes(&url) }).await
}

#[tauri::command]
async fn webdav_get(entry: String, url: String) -> Result<DavFile, String> {
    blocking(move || {
        let s = server(&entry)?;
        match davcache::get(&s, &url) {
            Ok(g) => Ok(DavFile { text: g.text, etag: g.etag, missing: false, offline: g.offline }),
            Err(webdav::Error::NotFound) => Ok(DavFile { text: String::new(), etag: None, missing: true, offline: false }),
            Err(e) => Err(e.to_string()),
        }
    })
    .await?
}

/// Three-way merge of the changes base -> each of `locals` into `server` (the open list and its undo steps).
#[tauri::command]
fn merge_lists(base: String, locals: Vec<String>, server: String) -> Vec<String> {
    locals.iter().map(|l| merge::merge3(&base, l, &server)).collect()
}

/// Write with `If-Match: etag`; with `base` (the text that was read) changes made meanwhile are merged. The error text starts with `conflict:` when the file changed meanwhile.
#[tauri::command]
async fn webdav_put(entry: String, url: String, text: String, etag: Option<String>, base: Option<String>) -> Result<DavPut, String> {
    blocking(move || {
        let s = server(&entry)?;
        davcache::put(&s, &url, &text, etag.as_deref(), base.as_deref()).map(|p| DavPut { etag: p.etag, offline: p.offline, merged: p.merged }).map_err(|e| match e {
            webdav::Error::Conflict => format!("conflict: {e}"),
            e => e.to_string(),
        })
    })
    .await?
}

#[tauri::command]
async fn webdav_etag(entry: String, url: String) -> Result<Option<String>, String> {
    blocking(move || {
        let s = server(&entry)?;
        match davcache::etag(&s, &url) {
            Err(webdav::Error::NotFound) => Ok(None),
            r => r.map_err(|e| e.to_string()),
        }
    })
    .await?
}

#[tauri::command]
async fn webdav_mkcol(entry: String, url: String) -> Result<(), String> {
    blocking(move || webdav::mkcol(&server(&entry)?, &url).map_err(|e| e.to_string())).await?
}

#[tauri::command]
async fn webdav_delete(entry: String, url: String) -> Result<(), String> {
    blocking(move || webdav::delete(&server(&entry)?, &url).map_err(|e| e.to_string())).await?
}

/// Move a file (copy + delete, so it also works between volumes such as the app storage and an SD card).
#[tauri::command]
fn move_file(from: String, to: String) -> Result<(), String> {
    if Path::new(&to).exists() {
        return Err(format!("{to} already exists"));
    }
    if let Some(dir) = Path::new(&to).parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::copy(&from, &to).map_err(|e| e.to_string())?;
    fs::remove_file(&from).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_file(path: String) -> Result<(), String> {
    fs::remove_file(&path).map_err(|e| e.to_string())
}

/// Window geometry (desktop): `~/.todo.txt/window.cfg`, lines `x=`, `y=`, `w=`, `h=`, `max=` (physical pixels).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod winstate {
    use super::{fs, home_dir};
    use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow, Window};

    fn file() -> std::path::PathBuf {
        home_dir().join(".todo.txt").join("window.cfg")
    }

    fn load() -> Option<(i32, i32, u32, u32, bool)> {
        let text = fs::read_to_string(file()).ok()?;
        let get = |k: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .map(|v| v.trim().to_string())
        };
        Some((
            get("x")?.parse().ok()?,
            get("y")?.parse().ok()?,
            get("w")?.parse().ok()?,
            get("h")?.parse().ok()?,
            get("max").map(|v| v == "true").unwrap_or(false),
        ))
    }

    /// Restore the saved geometry; if it is not on any monitor, centre on the primary one.
    pub fn restore(win: &WebviewWindow) {
        let Some((x, y, w, h, max)) = load() else { return };
        let monitors = win.available_monitors().unwrap_or_default();
        let (w, h) = (w.max(400), h.max(300));
        // visible = at least 120x60 px of the window overlap one monitor
        let visible = monitors.iter().any(|m| {
            let (mp, ms) = (m.position(), m.size());
            let ox = (x + w as i32).min(mp.x + ms.width as i32) - x.max(mp.x);
            let oy = (y + h as i32).min(mp.y + ms.height as i32) - y.max(mp.y);
            ox >= 120 && oy >= 60
        });
        if visible {
            let _ = win.set_size(PhysicalSize::new(w, h));
            let _ = win.set_position(PhysicalPosition::new(x, y));
        } else if let Ok(Some(m)) = win.primary_monitor().or_else(|_| win.current_monitor()) {
            let (mp, ms) = (m.position(), m.size());
            let (w, h) = (w.min(ms.width), h.min(ms.height));
            let _ = win.set_size(PhysicalSize::new(w, h));
            let _ = win.set_position(PhysicalPosition::new(
                mp.x + (ms.width - w) as i32 / 2,
                mp.y + (ms.height - h) as i32 / 2,
            ));
        }
        if max {
            let _ = win.maximize();
        }
    }

    pub fn save(win: &Window) {
        if win.is_minimized().unwrap_or(false) {
            return;
        }
        let max = win.is_maximized().unwrap_or(false);
        let old = load();
        let (x, y, w, h) = if max {
            // keep the last normal geometry
            match old {
                Some((x, y, w, h, _)) => (x, y, w, h),
                None => return,
            }
        } else {
            match (win.outer_position(), win.inner_size()) {
                (Ok(p), Ok(s)) => (p.x, p.y, s.width, s.height),
                _ => return,
            }
        };
        let _ = fs::create_dir_all(home_dir().join(".todo.txt"));
        let _ = fs::write(file(), format!("x={x}\ny={y}\nw={w}\nh={h}\nmax={max}\n"));
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_opener::init())
        .on_window_event(|_window, _event| {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let tauri::WindowEvent::Moved(_)
            | tauri::WindowEvent::Resized(_)
            | tauri::WindowEvent::CloseRequested { .. } = _event
            {
                winstate::save(_window);
            }
        })
        .setup(|app| {
            davcache::set_interactive(); // fast WebDAV cache mode (davcache= in todo.cfg)
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                use tauri::Manager;
                if let Some(win) = app.get_webview_window("main") {
                    winstate::restore(&win);
                }
            }
            // Android has no home folder: the private app folder plays that role (config, cache, credentials)
            #[cfg(target_os = "android")]
            {
                use tauri::Manager;
                let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
                let _ = fs::create_dir_all(&dir);
                std::env::set_var("HOME", &dir);
            }
            let _ = app;
            Ok(())
        });
    // no git on Android (the git commands do not exist there)
    #[cfg(not(target_os = "android"))]
    let builder = builder.invoke_handler(tauri::generate_handler![
                cfg_path,
                backup_create,
                folders_info,
                remember_folder,
                webdav_data_dir,
                file_info,
                crypt_policy_for,
                crypt_set_file,
                crypt_set_dir,
                backup_on_archive,
                read_text,
                write_text,
                crypt_status,
                crypt_unlock,
                crypt_remember,
                crypt_forget,
                crypt_lock,
                crypt_verify,
                crypt_set_enabled,
                crypt_convert,
                                list_txt_files,
                read_note,
                write_image,
                read_image,
                delete_image,
                write_note,
                delete_note,
                list_user_themes,
                export_themes,
                app_version,
                move_file,
                delete_file,
                webdav_login,
                webdav_logout,
                webdav_has_password,
                webdav_list,
                webdav_get,
                webdav_put,
                merge_lists,
                webdav_etag,
                webdav_state,
                webdav_cache_active,
                webdav_mkcol,
                webdav_delete,
                gitcmds::git_info,
                gitcmds::git_status,
                gitcmds::git_set,
                gitcmds::git_init,
                gitcmds::git_start,
                gitcmds::git_changed,
                gitcmds::git_sync,
                gitcmds::git_result
    ]);
    #[cfg(target_os = "android")]
    let builder = builder.invoke_handler(tauri::generate_handler![
                cfg_path,
                backup_create,
                folders_info,
                remember_folder,
                webdav_data_dir,
                file_info,
                crypt_policy_for,
                crypt_set_file,
                crypt_set_dir,
                backup_on_archive,
                read_text,
                write_text,
                crypt_status,
                crypt_unlock,
                crypt_remember,
                crypt_forget,
                crypt_lock,
                crypt_verify,
                crypt_set_enabled,
                crypt_convert,
                                list_txt_files,
                read_note,
                write_image,
                read_image,
                delete_image,
                write_note,
                delete_note,
                list_user_themes,
                export_themes,
                app_version,
                move_file,
                delete_file,
                webdav_login,
                webdav_logout,
                webdav_has_password,
                webdav_list,
                webdav_get,
                webdav_put,
                merge_lists,
                webdav_etag,
                webdav_state,
                webdav_cache_active,
                webdav_mkcol,
                webdav_delete
    ]);
    builder.run(tauri::generate_context!()).expect("error while running the todo.txt application");
}
