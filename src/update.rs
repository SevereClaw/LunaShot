//! Автообновление: свежий релиз на GitHub скачивается и подменяет exe на месте.
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

const LATEST: &str = "https://api.github.com/repos/SevereClaw/LunaShot/releases/latest";
const ASSET: &str = "lunashot.exe";
const LIMIT: u64 = 100 << 20; // больше ста мегабайт программа не весит
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Checking,
    Latest,
    Available(String),
    Loading(u32), // проценты
    Ready(String),
    Failed(String),
}

impl State {
    pub fn busy(&self) -> bool {
        matches!(self, State::Checking | State::Loading(_))
    }
}

#[derive(Debug, PartialEq)]
struct Release {
    version: String,
    url: String,
    size: u64,
    sha256: String,
}

/// Проверяет обновление и, если `install`, сразу ставит его. Работает в отдельном потоке.
pub fn run(exe: &Path, install: bool, report: impl Fn(State)) {
    report(State::Checking);
    report(attempt(exe, install, &report).unwrap_or_else(State::Failed));
}

fn attempt(exe: &Path, install: bool, report: &impl Fn(State)) -> Result<State, String> {
    let agent = agent();
    let text = agent
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| format!("Нет связи с GitHub: {e}"))?;
    let Some(release) = newer(&text, VERSION)? else { return Ok(State::Latest) };
    if !install {
        return Ok(State::Available(release.version));
    }
    report(State::Loading(0));
    let new = beside(exe, "new");
    let result = download(&agent, &release, &new, report).and_then(|()| swap(exe, &new));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result.map(|()| State::Ready(release.version))
}

pub fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .user_agent(concat!("lunashot/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into()
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let mut it = v.trim_start_matches('v').split('.').map(|n| n.parse().ok());
    let out = [it.next()??, it.next()??, it.next()??];
    it.next().is_none().then_some(out)
}

/// Релиз новее `current`. Пока сборка не прикрепила exe, релиз считается невышедшим.
fn newer(json: &str, current: &str) -> Result<Option<Release>, String> {
    let odd = || "GitHub прислал непонятный ответ".to_string();
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| odd())?;
    let tag = v["tag_name"].as_str().ok_or_else(odd)?;
    if numbers(tag).ok_or_else(odd)? <= numbers(current).ok_or_else(odd)? {
        return Ok(None);
    }
    let assets = v["assets"].as_array().ok_or_else(odd)?;
    let Some(a) = assets.iter().find(|a| a["name"] == ASSET && a["state"] == "uploaded") else {
        return Ok(None);
    };
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        url: a["browser_download_url"].as_str().ok_or_else(odd)?.to_string(),
        size: a["size"].as_u64().filter(|n| *n <= LIMIT).ok_or_else(odd)?,
        sha256: a["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .ok_or("У релиза нет контрольной суммы")?
            .to_lowercase(),
    }))
}

fn download(agent: &ureq::Agent, r: &Release, to: &Path, report: &impl Fn(State)) -> Result<(), String> {
    // Файл создаём до загрузки: если папка закрыта для записи, узнаем сразу.
    let file = fs::File::create(to).map_err(|e| format!("Нет доступа к папке программы: {e}"))?;
    let mut body = agent.get(&r.url).call().map_err(|e| format!("Не скачалось: {e}"))?;
    receive(body.body_mut().as_reader(), file, r, report)
}

/// Пишет файл и сверяет размер и контрольную сумму.
fn receive(from: impl Read, mut to: fs::File, r: &Release, report: &impl Fn(State)) -> Result<(), String> {
    let mut from = from.take(r.size + 1);
    let mut hash = Sha256::new();
    let mut buf = vec![0; 64 << 10];
    let (mut done, mut shown) = (0u64, 0);
    loop {
        let n = from.read(&mut buf).map_err(|e| format!("Загрузка прервалась: {e}"))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        to.write_all(&buf[..n]).map_err(|e| format!("Не записалось: {e}"))?;
        done += n as u64;
        let percent = (done * 100 / r.size.max(1)).min(100) as u32;
        if percent != shown {
            shown = percent;
            report(State::Loading(percent));
        }
    }
    to.sync_all().map_err(|e| format!("Не записалось: {e}"))?;
    let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if done != r.size || sum != r.sha256 {
        return Err("Файл повреждён при загрузке".into());
    }
    Ok(())
}

/// Соседний файл: `lunashot.exe` -> `lunashot.exe.new`.
fn beside(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    name.into()
}

static SWAPPING: Mutex<()> = Mutex::new(());

/// Перед выходом: дождаться конца подмены и не дать начаться новой, иначе exe может пропасть.
pub fn settle() {
    std::mem::forget(SWAPPING.lock());
}

/// Windows не даёт перезаписать запущенный exe, но даёт его переименовать.
fn swap(exe: &Path, new: &Path) -> Result<(), String> {
    let _guard = SWAPPING.lock();
    let old = beside(exe, "old");
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old).map_err(|e| format!("Не удалось заменить программу: {e}"))?;
    fs::rename(new, exe).map_err(|e| {
        let _ = fs::rename(&old, exe); // вернуть прежнюю версию на место
        format!("Не удалось заменить программу: {e}")
    })
}

/// Убирает прежнюю версию и недокачанный файл после перезапуска.
pub fn clean(exe: &Path) {
    let _ = fs::remove_file(beside(exe, "old"));
    let _ = fs::remove_file(beside(exe, "new"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: &str, assets: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","assets":[{assets}]}}"#)
    }
    const EXE: &str = r#"{"name":"lunashot.exe","state":"uploaded","size":3,"digest":"sha256:AB","browser_download_url":"https://x/y"}"#;

    #[test]
    fn only_a_newer_release_with_exe_counts() {
        let found = newer(&answer("v0.10.0", EXE), "0.9.1").unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.sha256.as_str()), ("0.10.0", "ab"));
        assert_eq!(newer(&answer("v0.9.1", EXE), "0.9.1"), Ok(None));
        assert_eq!(newer(&answer("v0.9.0", EXE), "0.9.1"), Ok(None));
        assert_eq!(newer(&answer("v1.0.0", ""), "0.9.1"), Ok(None));
        let no_sum = EXE.replace("sha256:AB", "");
        assert!(newer(&answer("v1.0.0", &no_sum), "0.9.1").is_err());
        assert!(newer(&answer("ночная", EXE), "0.9.1").is_err());
        assert!(newer("<html>", "0.9.1").is_err());
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunashot-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn damaged_download_is_rejected() {
        let dir = folder("download");
        // sha256("abc")
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let r = Release { version: "1.0.0".into(), url: String::new(), size: 3, sha256: sum.into() };
        let get = |data: &[u8]| receive(data, fs::File::create(dir.join("f")).unwrap(), &r, &|_| {});
        assert!(get(b"abc").is_ok());
        assert_eq!(fs::read(dir.join("f")).unwrap(), b"abc");
        for bad in [&b"ab"[..], b"abd", b"abcd", b""] {
            assert!(get(bad).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn swap_replaces_or_restores() {
        let dir = folder("swap");
        let exe = dir.join("lunashot.exe");
        let new = beside(&exe, "new");
        fs::write(&exe, "1").unwrap();
        fs::write(&new, "2").unwrap();
        fs::write(beside(&exe, "old"), "0").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "2");
        assert!(swap(&exe, &new).is_err()); // нового файла уже нет
        assert_eq!(fs::read_to_string(&exe).unwrap(), "2");
        clean(&exe);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
