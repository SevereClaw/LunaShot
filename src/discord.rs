//! Снимки для сайта на другом компьютере: папка сайта повторяется в канале Discord через вебхук,
//! а CyberSite забирает их оттуда. Появился файл — ушло сообщение, исчез — сообщение удаляется.
use crate::{captions, log, output, settings, update};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, RecvTimeoutError, Sender},
        Mutex, OnceLock,
    },
    thread,
    time::Duration,
};

/// Сколько последних снимков отправлять: больше сайт не показывает.
const KEEP: usize = 100;
/// Файл тяжелее уменьшается: больше десяти мегабайт Discord не берёт, сайту хватает и 1600 точек.
const HEAVY: u64 = 8 << 20;
const SIDE: u32 = 1600;
/// Как часто заглядывать в папку: файл могли убрать и мимо программы.
const LOOK: Duration = Duration::from_secs(60);
/// Пауза после неудачи.
const REST: Duration = Duration::from_secs(300);

enum Ask {
    Look,
    Connect(String),
    Disconnect,
}

static ASK: OnceLock<Sender<Ask>> = OnceLock::new();
static STATUS: Mutex<Status> = Mutex::new(Status { link: Link::Off, name: String::new(), sent: 0, problem: None });

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Link {
    #[default]
    Off,
    Checking,
    On,
}

/// Что показать на странице лаунчера.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub link: Link,
    /// Имя вебхука.
    pub name: String,
    /// Сколько снимков сейчас в канале.
    pub sent: usize,
    pub problem: Option<String>,
}

pub fn status() -> Status {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}

fn tell(status: Status) {
    if let Ok(mut s) = STATUS.lock() {
        *s = status;
    }
}

fn path() -> PathBuf {
    settings::path().with_file_name("discord.json")
}

/// Вебхук подключён.
pub fn connected() -> bool {
    State::load(&path()).is_ok_and(|s| !s.webhook.is_empty())
}

/// Папка сайта могла измениться.
pub fn look() {
    send(Ask::Look);
}

/// Подключает вебхук; что вышло, покажет `status`.
pub fn connect(webhook: String) {
    tell(Status { link: Link::Checking, ..Status::default() });
    send(Ask::Connect(webhook));
}

/// Забывает вебхук. Отправленные снимки остаются в канале.
pub fn disconnect() {
    send(Ask::Disconnect);
}

fn send(ask: Ask) {
    if let Some(to) = ASK.get() {
        let _ = to.send(ask);
    }
}

/// Запускает отправку в фоне. `report` вызывается, когда меняется `status`.
pub fn start(report: impl Fn() + Send + 'static) {
    let (to, asks) = channel();
    if ASK.set(to).is_err() {
        return;
    }
    thread::spawn(move || {
        let (file, folder) = (path(), output::site_folder());
        let (mut wait, mut last) = (Duration::ZERO, String::new());
        let mut refused = None; // почему не подключился последний вебхук
        loop {
            publish(&file, refused.clone().or(Some(last.clone()).filter(|e| !e.is_empty())));
            report();
            match asks.recv_timeout(wait) {
                Ok(Ask::Connect(webhook)) => {
                    refused = attach(&file, &webhook).err();
                    if refused.is_none() {
                        publish(&file, None); // первые снимки могут уходить долго
                        report();
                    }
                }
                Ok(Ask::Disconnect) => refused = detach(&file).err(),
                Ok(Ask::Look) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let result = State::load(&file).and_then(|mut state| {
                if state.webhook.is_empty() {
                    return Ok(());
                }
                let hook = Hook { agent: update::agent(), url: state.webhook.clone() };
                captions::load(&folder).and_then(|texts| {
                    let apps = captions::apps(&folder).unwrap_or_default(); // без них снимки тоже нужны
                    sync(&folder, &texts, &apps, &file, &mut state, &hook)
                })
            });
            wait = if result.is_ok() { LOOK } else { REST };
            // Одна и та же ошибка повторяется каждые пять минут: в журнале хватит одной записи.
            let now = result.err().unwrap_or_default();
            if !now.is_empty() && now != last {
                log::write(&format!("Снимки для сайта, Discord: {now}"));
            }
            last = now;
        }
    });
}

/// Обновляет `status` по тому, что записано в файле.
fn publish(file: &Path, problem: Option<String>) {
    let (state, problem) = match State::load(file) {
        Ok(s) => (s, problem),
        Err(e) => (State::default(), Some(e)),
    };
    let on = !state.webhook.is_empty();
    tell(Status {
        link: if on { Link::On } else { Link::Off },
        sent: if on { state.sent.len() } else { 0 },
        name: state.name,
        problem,
    });
}

/// Проверяет вебхук и запоминает его вместе с именем.
fn attach(file: &Path, webhook: &str) -> Result<(), String> {
    let hook = Hook { agent: update::agent(), url: webhook.into() };
    let name = hook.name()?;
    let mut state = State::load(file)?;
    state.switch(webhook, name);
    state.save(file)
}

fn detach(file: &Path) -> Result<(), String> {
    let mut state = State::load(file)?;
    state.webhook.clear();
    state.name.clear();
    state.save(file)
}

/// Адрес вебхука в едином виде; `None` — в тексте не он.
pub fn webhook(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("https://")?;
    let (host, rest) = rest.split_once('/')?;
    if !["", "ptb.", "canary."].iter().any(|p| ["discord.com", "discordapp.com"].iter().any(|d| host == format!("{p}{d}"))) {
        return None;
    }
    let (_, rest) = rest.strip_prefix("api/")?.split_once("webhooks/")?;
    let (id, token) = rest.split(['?', '#']).next()?.trim_end_matches('/').split_once('/')?;
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let good = !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && token.len() > 20 && token.chars().all(plain);
    good.then(|| format!("https://discord.com/api/v10/webhooks/{id}/{token}"))
}

/// Чем не подошёл текст, в котором `webhook` не нашёл ссылку.
pub fn wrong(text: &str) -> &'static str {
    let text = text.trim();
    if text.is_empty() {
        "В буфере обмена нет ссылки. В Discord нажми «Копировать URL вебхука» и попробуй ещё раз"
    } else if text.starts_with("https://") && text.contains("/channels/") {
        "Это ссылка на канал, она нужна в CyberSite. Сюда вставь URL вебхука, шаг 3"
    } else if text.contains("/webhooks/") {
        "Ссылка вебхука скопирована не целиком. Нажми «Копировать URL вебхука» ещё раз"
    } else {
        "В буфере обмена не ссылка вебхука. Скопируй её, как в шаге 3, и попробуй ещё раз"
    }
}

/// Номер вебхука: ссылку без него не узнать, а секрета в нём нет.
fn number(webhook: &str) -> &str {
    webhook.rsplit('/').nth(1).unwrap_or_default()
}

/// Вебхук и что им отправлено: имя файла → номер сообщения.
#[derive(Debug, Default, PartialEq)]
struct State {
    webhook: String,
    name: String,
    /// Чьи сообщения в `sent`: после отключения ссылки уже нет, а повторно отправлять их незачем.
    number: String,
    sent: Map<String, Value>,
    /// С какими подписями: имя файла → текст. Без подписи имени здесь нет.
    said: Map<String, Value>,
}

impl State {
    fn switch(&mut self, webhook: &str, name: String) {
        if self.number != number(webhook) {
            self.said = Map::new();
            self.sent = Map::new(); // в новом канале снимков ещё нет
        }
        self.number = number(webhook).into();
        self.webhook = webhook.into();
        self.name = name;
    }

    fn say(&mut self, name: String, text: &str) {
        if text.is_empty() {
            self.said.remove(&name);
        } else {
            self.said.insert(name, text.into());
        }
    }

    /// Нет файла — не подключено. Нечитаемый файл — ошибка: иначе всё ушло бы второй раз.
    fn load(file: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let map = |key: &str| v[key].as_object().cloned().unwrap_or_default();
        let (sent, said) = (map("sent"), map("said"));
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_string();
        let webhook = text("webhook");
        // В файле версии 0.8 номера отдельно нет.
        let number = v["number"].as_str().unwrap_or(number(&webhook)).into();
        Ok(State { name: text("name"), number, webhook, sent, said })
    }

    fn save(&self, file: &Path) -> Result<(), String> {
        fs::create_dir_all(file.parent().ok_or("некуда сохранить")?).map_err(|e| e.to_string())?;
        let tmp = file.with_extension("tmp");
        let text = json!({
            "webhook": self.webhook, "name": self.name, "number": self.number, "sent": self.sent, "said": self.said,
        })
        .to_string();
        fs::write(&tmp, text).and_then(|()| fs::rename(&tmp, file)).map_err(|e| e.to_string())
    }
}

trait Channel {
    /// Отправляет картинку с подписью и именем программы, возвращает номер сообщения.
    fn post(&self, name: &str, text: &str, app: &str, png: &[u8]) -> Result<String, String>;
    /// Меняет подпись.
    fn edit(&self, id: &str, text: &str) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// Приводит канал в соответствие с папкой. Каждый шаг сразу запоминается.
fn sync(
    folder: &Path, texts: &HashMap<String, String>, apps: &HashMap<String, String>, file: &Path, state: &mut State,
    channel: &impl Channel,
) -> Result<(), String> {
    let mut names = files(folder)?;
    let gone: Vec<String> = state.sent.keys().filter(|n| !names.contains(n)).cloned().collect();
    for name in gone {
        channel.delete(state.sent[&name].as_str().unwrap_or_default())?;
        state.sent.remove(&name);
        state.said.remove(&name);
        state.save(file)?;
    }
    names.sort(); // имя — это время
    let skip = names.len().saturating_sub(KEEP);
    let mut failed = None;
    for name in names.into_iter().skip(skip) {
        let text = texts.get(&name).map_or("", String::as_str);
        if let Some(id) = state.sent.get(&name) {
            if state.said.get(&name).map_or("", |v| v.as_str().unwrap_or_default()) != text {
                channel.edit(id.as_str().unwrap_or_default(), text)?;
                state.say(name, text);
                state.save(file)?;
            }
            continue;
        }
        // Битый файл не должен задерживать остальные.
        let png = match picture(&folder.join(&name)) {
            Ok(png) => png,
            Err(e) => {
                failed = Some(format!("{name}: {e}"));
                continue;
            }
        };
        let id = channel.post(&name, text, apps.get(&name).map_or("", String::as_str), &png)?;
        state.sent.insert(name.clone(), id.into());
        state.say(name, text);
        state.save(file)?;
    }
    failed.map_or(Ok(()), Err)
}

/// Снимки в папке сайта. Нет папки — нет и снимков, а другая ошибка не повод удалять их из канала.
fn files(folder: &Path) -> Result<Vec<String>, String> {
    let list = match fs::read_dir(folder) {
        Ok(list) => list,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut names = Vec::new();
    for entry in list {
        let name = entry.map_err(|e| e.to_string())?.file_name().to_string_lossy().into_owned();
        if name.ends_with(".png") {
            names.push(name);
        }
    }
    Ok(names)
}

fn picture(file: &Path) -> Result<Vec<u8>, String> {
    if fs::metadata(file).map_err(|e| e.to_string())?.len() <= HEAVY {
        return fs::read(file).map_err(|e| e.to_string());
    }
    let (rgba, w, h) = output::read_png(file)?;
    let (rgba, w, h) = output::shrink(&rgba, w, h, (SIDE, SIDE));
    let tmp = std::env::temp_dir().join(format!("lunashot-site-{}.png", std::process::id()));
    let small = fs::File::create(&tmp)
        .map_err(|e| e.to_string())
        .and_then(|f| output::write_png(f, &rgba, w, h))
        .and_then(|()| fs::read(&tmp).map_err(|e| e.to_string()));
    let _ = fs::remove_file(&tmp);
    small
}

struct Hook {
    agent: ureq::Agent,
    url: String,
}

/// Понятная причина. Адреса вебхука в ней нет: по нему в канал может писать кто угодно.
fn reason(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(401 | 404) => "вебхук удалён или ссылка неверная, скопируй её заново".into(),
        ureq::Error::StatusCode(413) => "картинка слишком большая".into(),
        ureq::Error::StatusCode(429) => "Discord просит подождать".into(),
        ureq::Error::StatusCode(n) => format!("Discord ответил {n}"),
        e => format!("нет связи: {e}"),
    }
}

impl Hook {
    fn name(&self) -> Result<String, String> {
        let text = self.agent.get(&self.url).call().and_then(|mut r| r.body_mut().read_to_string()).map_err(reason)?;
        let v: Value = serde_json::from_str(&text).map_err(|_| "непонятный ответ Discord")?;
        Ok(v["name"].as_str().unwrap_or("без имени").into())
    }
}

impl Channel for Hook {
    fn post(&self, name: &str, text: &str, app: &str, png: &[u8]) -> Result<String, String> {
        let (kind, body) = form(name, text, app, png);
        let text = self
            .agent
            .post(format!("{}?wait=true", self.url))
            .header("Content-Type", kind)
            .send(&body[..])
            .and_then(|mut r| r.body_mut().read_to_string())
            .map_err(reason)?;
        let v: Value = serde_json::from_str(&text).map_err(|_| "непонятный ответ Discord")?;
        Ok(v["id"].as_str().ok_or("Discord не назвал номер сообщения")?.into())
    }

    fn edit(&self, id: &str, text: &str) -> Result<(), String> {
        let request = self.agent.patch(format!("{}/messages/{id}", self.url)).header("Content-Type", "application/json");
        match request.send(says(text).to_string()) {
            Ok(_) | Err(ureq::Error::StatusCode(404)) => Ok(()), // сообщение удалили в самом Discord
            Err(e) => Err(reason(e)),
        }
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        match self.agent.delete(format!("{}/messages/{id}", self.url)).call() {
            // Сообщения уже нет: удалили в самом Discord.
            Ok(_) | Err(ureq::Error::StatusCode(404)) => Ok(()),
            Err(e) => Err(reason(e)),
        }
    }
}

/// Подпись для Discord: «@everyone» в ней никого не позовёт.
fn says(text: &str) -> Value {
    json!({ "content": text, "allowed_mentions": { "parse": [] } })
}

/// Тело запроса с подписью, одним файлом и его Content-Type. Программа — описание файла.
fn form(name: &str, text: &str, app: &str, png: &[u8]) -> (String, Vec<u8>) {
    let mut message = says(text);
    message["attachments"] = json!([{ "id": 0, "filename": name, "description": app }]);
    let mark = "lunashot-7f3a91c2d4e85b60";
    let head = format!(
        "--{mark}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n{}\r\n\
         --{mark}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\nContent-Type: image/png\r\n\r\n",
        message
    );
    let body = [head.as_bytes(), png, format!("\r\n--{mark}--\r\n").as_bytes()].concat();
    (format!("multipart/form-data; boundary={mark}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const TOKEN: &str = "abcDEF_123-abcDEF_123-abc";

    #[test]
    fn only_discord_webhooks_are_accepted() {
        let want = Some(format!("https://discord.com/api/v10/webhooks/123/{TOKEN}"));
        for host in ["discord.com/api", "discordapp.com/api", "ptb.discord.com/api", "discord.com/api/v9"] {
            assert_eq!(webhook(&format!("  https://{host}/webhooks/123/{TOKEN}?wait=true\n")), want);
        }
        for bad in [
            String::new(),
            format!("http://discord.com/api/webhooks/123/{TOKEN}"),
            format!("https://discord.com.evil.ru/api/webhooks/123/{TOKEN}"),
            format!("https://evil.ru/discord.com/api/webhooks/123/{TOKEN}"),
            format!("https://discord.com/api/webhooks/abc/{TOKEN}"),
            format!("https://discord.com/api/webhooks/123/{TOKEN}/messages"),
            "https://discord.com/api/webhooks/123/".into(),
            "https://discord.com/channels/1/2".into(),
        ] {
            assert_eq!(webhook(&bad), None, "{bad}");
        }
    }

    #[test]
    fn wrong_text_is_explained() {
        for (text, want) in [
            (" ", "нет ссылки"),
            ("https://discord.com/channels/1/2", "на канал"),
            ("https://discord.com/api/webhooks/123/", "не целиком"),
            ("привет", "не ссылка вебхука"),
        ] {
            assert!(wrong(text).contains(want), "{text}");
        }
    }

    #[test]
    fn reconnecting_the_same_webhook_sends_nothing_twice() {
        let dir = std::env::temp_dir().join(format!("lunashot-again-{}", std::process::id()));
        let file = dir.join("discord.json");
        fs::create_dir_all(&dir).unwrap();
        let url = |n: u32| format!("https://discord.com/api/v10/webhooks/{n}/{TOKEN}");
        // Файл от версии 0.8.
        fs::write(&file, json!({ "webhook": url(1), "sent": { "a.png": "7" } }).to_string()).unwrap();
        detach(&file).unwrap();
        let mut state = State::load(&file).unwrap();
        assert!(state.webhook.is_empty() && !fs::read_to_string(&file).unwrap().contains(TOKEN));
        state.switch(&url(1), "Луна".into());
        assert_eq!(state.sent.len(), 1);
        state.switch(&url(2), "Луна".into());
        assert!(state.sent.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn form_holds_the_file() {
        let (kind, body) = form("a.png", "Луна", "Dota 2", &[0, 1, 255]);
        assert!(String::from_utf8_lossy(&body).contains(r#""description":"Dota 2""#));
        let mark = kind.split_once("boundary=").unwrap().1;
        assert!(body.starts_with(format!("--{mark}\r\n").as_bytes()));
        assert!(body.ends_with([&b"\r\n\r\n\x00\x01\xff\r\n--"[..], mark.as_bytes(), b"--\r\n"].concat().as_slice()));
    }

    #[derive(Default)]
    struct Fake {
        posts: RefCell<Vec<String>>,
        deletes: RefCell<Vec<String>>,
        edits: RefCell<Vec<(String, String)>>,
        down: Cell<bool>,
    }

    /// Снимок, у которого известна программа.
    fn first() -> String {
        "2026-12-25_01-00-02.png".into()
    }

    impl Channel for Fake {
        fn edit(&self, id: &str, text: &str) -> Result<(), String> {
            self.edits.borrow_mut().push((id.into(), text.into()));
            Ok(())
        }
        fn post(&self, name: &str, _: &str, app: &str, _: &[u8]) -> Result<String, String> {
            if self.down.get() {
                return Err("нет связи".into());
            }
            assert_eq!(app, if name == first() { "Dota 2" } else { "" });
            self.posts.borrow_mut().push(name.into());
            Ok(format!("id {name}"))
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.deletes.borrow_mut().push(id.into());
            Ok(())
        }
    }

    #[test]
    fn channel_follows_the_folder() {
        let dir = std::env::temp_dir().join(format!("lunashot-discord-{}", std::process::id()));
        let (folder, file) = (dir.join("На сайт"), dir.join("discord.json"));
        let (mut texts, apps) = (HashMap::new(), HashMap::from([(first(), "Dota 2".to_string())]));
        let (fake, mut state) = (Fake::default(), State { webhook: "w".into(), ..State::default() });
        sync(&folder, &texts, &apps, &file, &mut state, &fake).unwrap(); // папки ещё нет
        fs::create_dir_all(&folder).unwrap();
        let name = |i: usize| format!("2026-12-25_01-{:02}-{:02}.png", i / 60, i % 60);
        for i in 0..KEEP + 2 {
            fs::write(folder.join(name(i)), "png").unwrap();
        }
        fs::write(folder.join("недописанный.tmp"), "").unwrap();

        fake.down.set(true);
        assert!(sync(&folder, &texts, &apps, &file, &mut state, &fake).is_err());
        assert!(state.sent.is_empty());
        fake.down.set(false);
        sync(&folder, &texts, &apps, &file, &mut state, &fake).unwrap();
        assert_eq!(*fake.posts.borrow(), (2..KEEP + 2).map(name).collect::<Vec<_>>(), "только последние, по порядку");

        // После перезапуска ничего не уходит второй раз, а удалённый файл исчезает и из канала.
        let mut state = State::load(&file).unwrap();
        fs::write(folder.join(name(KEEP + 9)), "png").unwrap();
        fs::remove_file(folder.join(name(5))).unwrap();
        sync(&folder, &texts, &apps, &file, &mut state, &fake).unwrap();
        assert_eq!(*fake.deletes.borrow(), [format!("id {}", name(5))]);
        assert_eq!(fake.posts.borrow().len(), KEEP + 1);
        assert_eq!(fake.posts.borrow().last(), Some(&name(KEEP + 9)));
        assert_eq!(State::load(&file).unwrap(), state);

        // Подпись меняется в том же сообщении и только когда она другая.
        for text in ["Улика", "Улика", ""] {
            texts.insert(name(KEEP + 9), text.to_string());
            sync(&folder, &texts, &apps, &file, &mut state, &fake).unwrap();
        }
        let id = format!("id {}", name(KEEP + 9));
        assert_eq!(*fake.edits.borrow(), [(id.clone(), "Улика".into()), (id, String::new())]);
        assert_eq!(fake.posts.borrow().len(), KEEP + 1);
        assert_eq!(State::load(&file).unwrap(), state);

        fs::write(&file, "{").unwrap();
        assert!(State::load(&file).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn heavy_picture_is_shrunk() {
        let file = std::env::temp_dir().join(format!("lunashot-heavy-{}.png", std::process::id()));
        let (w, h) = (2400u32, 1200u32);
        let mut x = 1u32;
        let noise: Vec<u8> = (0..w * h * 4)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 24) as u8
            })
            .collect();
        output::write_png(fs::File::create(&file).unwrap(), &noise, w, h).unwrap();
        assert!(fs::metadata(&file).unwrap().len() > HEAVY);
        let small = picture(&file).unwrap();
        assert!((small.len() as u64) < HEAVY);
        fs::write(&file, &small).unwrap();
        let (_, w, h) = output::read_png(&file).unwrap();
        assert_eq!((w, h), (1600, 800));
        fs::remove_file(file).unwrap();
    }
}
