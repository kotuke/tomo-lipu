//! Папки и документы для дерева в боковой панели: файлов iCloud Drive или Google Диска.
//!
//! У Google это либо плоский список выбранных файлов, либо дерево из метаданных Диска (`catalog`).
//!
//! По умолчанию дерево хранится рядом с документами; в строгом режиме — только в памяти.

use std::collections::{BTreeSet, HashMap};

use rune::rune_json::{self, Value, json};

use super::net::{Api, ApiError, escape};

mod catalog;
pub(super) use catalog::Catalog;

/// Верхний уровень.
pub const ROOT: &str = "";
/// Как часто обновляем список сам по себе и как скоро пробуем снова после сбоя.
pub(crate) const EVERY: f64 = 180.0;
pub(crate) const AGAIN: f64 = 30.0;
/// Глубже вложенность не разбираем: Google не даёт больше ста уровней.
const DEEPEST: usize = 100;
/// Только что выбранный файл попадает в список Google не сразу: столько раз и так часто смотрим снова.
const TRIES: u8 = 6;
pub(crate) const SOON: f64 = 3.0;
const VERSION: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub name: String,
    parent: String,
    pub folder: bool,
    /// Вид документа, если место его называет. У файла на диске вид виден по расширению.
    pub kind: Option<usize>,
    /// Ограничения Google известны только при доступе к метаданным Диска.
    can_edit: bool,
}

impl Item {
    pub(crate) fn new(id: String, name: String, parent: String, folder: bool) -> Self {
        Self { id, name, parent, folder, kind: None, can_edit: true }
    }
}

pub(crate) struct Listing {
    pub(crate) account: String,
    items: Vec<Item>,
}

impl Listing {
    pub(crate) fn new(account: String, items: Vec<Item>) -> Self {
        Self { account, items }
    }
}

pub(super) fn about_url(host: &str) -> String {
    format!("{host}/drive/v3/about?fields={}", escape("user(emailAddress)"))
}

fn ask(api: &Api, url: &str) -> Result<Value, ApiError> {
    api.get(url).map_err(|e| match e {
        ApiError::Denied(why) if why.contains("insufficient authentication scopes") => ApiError::SignIn,
        e => e,
    })
}

/// Проверяем конкретный файл непосредственно перед получением содержимого.
/// Из старого списка, права редактирования и отсутствующего поля разрешение не выводим.
pub(super) fn check_copy(api: &Api, file: &str, ask_owner: bool) -> Result<Option<String>, ApiError> {
    let fields = if ask_owner { "name,ownedByMe,capabilities(canDownload,canCopy)" } else { "capabilities(canDownload,canCopy)" };
    let url = format!("{}/drive/v3/files/{}?supportsAllDrives=true&fields={}", api.hosts.drive, escape(file), escape(fields));
    let meta = ask(api, &url)?;
    let allowed = |key: &str| meta.get("capabilities").and_then(|v| v.get(key)).and_then(Value::as_bool) == Some(true);
    if !allowed("canDownload") || !allowed("canCopy") {
        return Err(ApiError::CopyRestricted);
    }
    if ask_owner && meta.get("ownedByMe").and_then(Value::as_bool) != Some(true) {
        let title = meta.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or(ApiError::CopyRestricted)?;
        return Ok(Some(title.into()));
    }
    Ok(None)
}

/// `mimes` это типы файлов, которые умеет приложение, и номера их видов.
pub(super) fn list(api: &Api, mimes: &[(&'static str, usize)]) -> Result<Listing, ApiError> {
    let drive = format!("{}/drive/v3", api.hosts.drive);
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let about = ask(api, &about_url(&api.hosts.drive))?;
    let account = about.get("user").map(|u| text(u, "emailAddress")).unwrap_or_default();
    let types: Vec<_> = mimes.iter().map(|(m, _)| format!("mimeType = '{m}'")).collect();
    let query = escape(&format!("trashed = false and ({})", types.join(" or ")));
    let fields = escape("nextPageToken,files(id,name,mimeType)");
    let mut items = Vec::new();
    let mut page = String::new();
    loop {
        let found = ask(api, &format!("{drive}/files?pageSize=1000&q={query}&fields={fields}{page}"))?;
        for f in found.get("files").and_then(Value::as_array).into_iter().flatten() {
            let mime = text(f, "mimeType");
            let kind = mimes.iter().find(|(m, _)| *m == mime).map(|(_, kind)| *kind);
            items.push(Item { kind, ..Item::new(text(f, "id"), text(f, "name"), ROOT.to_owned(), false) });
        }
        match text(&found, "nextPageToken") {
            next if next.is_empty() => return Ok(Listing { account, items }),
            next => page = format!("&pageToken={}", escape(&next)),
        }
    }
}

/// Подключённый Диск. Пока его нет, приложение предлагает подключить Google.
#[derive(Default)]
pub struct Drive {
    pub(crate) catalog: bool,
    pub account: String,
    items: Vec<Item>,
    /// Номер в `items` по идентификатору.
    places: HashMap<String, usize>,
    /// Содержимое папок, уже в том порядке, в котором его показывать.
    kids: HashMap<String, Vec<usize>>,
    /// Раскрытые папки и книги с несколькими листами.
    open: BTreeSet<String>,
    /// Список уже приходил, хотя бы в прошлый раз.
    pub loaded: bool,
    pub trouble: Option<ApiError>,
    /// Файлы, которые только что выбрали, и сколько раз ещё ждём их в списке.
    awaited: (Vec<String>, u8),
    pub(crate) busy: bool,
    pub(crate) next: f64,
    /// Показывать и папки, где документов нет: в них кладут новые.
    pub(crate) whole: bool,
}

impl Drive {
    pub(crate) fn fill(&mut self, l: Listing) {
        self.account = l.account;
        self.items = l.items;
        self.loaded = true;
        self.arrange();
        self.localize();
        // Папка могла исчезнуть, а помнить о ней вечно незачем.
        let known = &self.places;
        self.open.retain(|id| known.contains_key(id));
    }

    /// Язык мог поменяться после чтения каталога. Реальные папки не переводим.
    pub(crate) fn localize(&mut self) {
        if self.catalog {
            for (id, name) in catalog::sections() {
                if let Some(i) = self.places.get(id) {
                    self.items[*i].name = name.into();
                }
            }
        }
    }

    pub(crate) fn await_files(&mut self, files: Vec<String>) {
        self.awaited = (files, TRIES);
    }

    /// Нет ли в списке того, что только что выбрали. Тогда скоро нужно посмотреть снова.
    pub(crate) fn is_short(&mut self) -> bool {
        self.awaited.0.retain(|id| !self.places.contains_key(id));
        self.awaited.1 = self.awaited.1.saturating_sub(1);
        !self.awaited.0.is_empty() && self.awaited.1 > 0
    }

    fn arrange(&mut self) {
        self.index();
        // Оставляем только папки, в глубине которых есть документы: в iCloud Drive полно папок с фото.
        let mut kept = vec![self.whole; self.items.len()];
        for i in (0..self.items.len()).filter(|i| !self.items[*i].folder) {
            let mut at = Some(i);
            while let Some(i) = at.filter(|i| !kept[*i]) {
                kept[i] = true;
                at = self.folder_of(i);
            }
        }
        let mut kept = kept.into_iter();
        self.items.retain(|_| kept.next().unwrap_or(false));
        self.index();
        self.kids.clear();
        for i in 0..self.items.len() {
            let home = self.folder_of(i).map_or(ROOT.to_owned(), |p| self.items[p].id.clone());
            self.kids.entry(home).or_default().push(i);
        }
        for (parent, list) in &mut self.kids {
            // «Мой диск» идёт первым на любом языке.
            if self.catalog && parent == ROOT {
                continue;
            }
            list.sort_by_cached_key(|i| {
                let f = &self.items[*i];
                (!f.folder, f.name.to_lowercase(), f.id.clone())
            });
        }
    }

    fn index(&mut self) {
        self.places = self.items.iter().enumerate().map(|(i, f)| (f.id.clone(), i)).collect();
    }

    fn folder_of(&self, i: usize) -> Option<usize> {
        self.places.get(&self.items[i].parent).copied().filter(|p| self.items[*p].folder)
    }

    /// Папки над файлом, начиная с ближайшей.
    fn above(&self, id: &str) -> impl Iterator<Item = &Item> {
        let first = self.places.get(id).and_then(|i| self.folder_of(*i));
        let depth = DEEPEST + usize::from(self.catalog);
        std::iter::successors(first, |i| self.folder_of(*i)).take(depth).map(|i| &self.items[i])
    }

    pub fn kids(&self, folder: &str) -> impl Iterator<Item = &Item> {
        self.kids.get(folder).into_iter().flatten().map(|i| &self.items[*i])
    }

    pub fn has(&self, id: &str) -> bool {
        self.places.contains_key(id)
    }

    pub(crate) fn item(&self, id: &str) -> Option<&Item> {
        self.places.get(id).map(|i| &self.items[*i])
    }

    pub(crate) fn can_edit(&self, id: &str) -> bool {
        self.item(id).is_none_or(|item| item.can_edit)
    }

    /// Отсутствие в списке выбранных файлов или до первой загрузки каталога не означает
    /// потерю доступа. Только что созданный файл тоже может появиться с задержкой.
    pub(crate) fn read_only(&self, id: &str) -> bool {
        self.catalog && match self.item(id) {
            Some(item) => !item.can_edit,
            None => self.loaded && !(self.awaited.1 > 0 && self.awaited.0.iter().any(|f| f == id)),
        }
    }

    /// Документы, в названии которых есть `lower`.
    pub fn found(&self, lower: &str) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |f| !f.folder && f.name.to_lowercase().contains(lower))
    }

    pub fn folders(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|f| f.folder)
    }

    /// «Library / Events». Пусто для верхнего уровня.
    pub fn path(&self, id: &str) -> String {
        let mut names: Vec<_> = self.above(id).map(|f| f.name.as_str()).collect();
        names.reverse();
        names.join(" / ")
    }

    pub fn is_open(&self, id: &str) -> bool {
        self.open.contains(id)
    }

    pub(crate) fn toggle(&mut self, id: &str) {
        if !self.open.remove(id) {
            self.open.insert(id.to_owned());
        }
    }

    pub(crate) fn unfold(&mut self, id: &str) {
        self.open.insert(id.to_owned());
    }

    /// Раскрывает всё, что скрывает файл.
    pub(crate) fn reveal(&mut self, id: &str) {
        let path: Vec<_> = self.above(id).map(|f| f.id.clone()).collect();
        self.open.extend(path);
    }

    pub(crate) fn connection_only(&self) -> Self {
        Self { account: self.account.clone(), catalog: self.catalog, ..Self::default() }
    }

    pub(crate) fn to_text(&self) -> String {
        let item = |f: &Item| {
            json!([f.id.clone(), f.name.clone(), f.parent.clone(), f.folder, f.kind.map(|k| k as i64), f.can_edit])
        };
        let open = self.open.iter().map(|id| id.clone().into()).collect();
        json!({
            "version": VERSION,
            "catalog": self.catalog,
            "account": self.account.clone(),
            "loaded": self.loaded,
            "whole": self.whole,
            "open": Value::Array(open),
            "items": Value::Array(self.items.iter().map(item).collect()),
        })
        .to_string()
    }

    /// `None`, если файл повреждён или из другой версии: тогда Google просто подключают заново.
    pub(crate) fn from_text(text: &str) -> Option<Self> {
        let v = rune_json::parse_owned(text).ok()?;
        if v.get("version")?.as_i64()? != VERSION {
            return None;
        }
        let item = |v: &Value| {
            let v = v.as_array()?;
            let text = |i: usize| Some(v.get(i)?.as_str()?.to_owned());
            Some(Item {
                id: text(0)?,
                name: text(1)?,
                parent: text(2)?,
                folder: v.get(3)?.as_bool()?,
                // Прежние версии вид не записывали. Он придёт со следующим списком.
                kind: v.get(4).and_then(Value::as_u64).map(|k| k as usize),
                can_edit: v.get(5).and_then(Value::as_bool).unwrap_or(true),
            })
        };
        let mut drive = Self {
            catalog: v.get("catalog").and_then(Value::as_bool).unwrap_or(false),
            account: v.get("account")?.as_str()?.to_owned(),
            loaded: v.get("loaded")?.as_bool()?,
            whole: v.get("whole").and_then(Value::as_bool).unwrap_or(false),
            items: v.get("items")?.as_array()?.iter().map(item).collect::<Option<_>>()?,
            open: v.get("open")?.as_array()?.iter().map(|id| id.as_str().map(str::to_owned)).collect::<Option<_>>()?,
            ..Default::default()
        };
        drive.arrange();
        drive.localize();
        Some(drive)
    }
}

#[cfg(test)]
mod catalog_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(super) const DOC: &[(&str, usize)] = &[("application/vnd.google-apps.document", 2)];
    pub(super) const BOTH: &[(&str, usize)] = &[DOC[0], ("application/vnd.google-apps.spreadsheet", 5)];

    pub(crate) fn listing(items: &[(&str, &str, bool)]) -> Listing {
        let item = |(id, parent, folder): &(&str, &str, bool)| {
            Item::new((*id).into(), id.to_uppercase(), (*parent).into(), *folder)
        };
        Listing { account: "alex@example.com".into(), items: items.iter().map(item).collect() }
    }

    pub(crate) fn view_only(file: &str) -> Listing {
        let mut files = listing(&[(file, "", false)]);
        files.items[0].can_edit = false;
        files
    }

    fn names<'a>(items: impl Iterator<Item = &'a Item>) -> Vec<&'a str> {
        items.map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn about_only_requests_the_account_email() {
        let google = fake_google::start(0);
        let api = Api::local(google.port);
        assert_eq!(list(&api, DOC).unwrap().account, "alex@example.com");
        for fields in ["user", "user(emailAddress,displayName)", "*"] {
            let url = format!("{}/drive/v3/about?fields={}", api.hosts.drive, escape(fields));
            assert!(matches!(api.get(&url), Err(ApiError::Refused(_))));
        }
    }

    #[test]
    fn chosen_files_come_page_by_page() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_drive);
        let api = Api::local(google.port);
        assert_eq!(list(&api, DOC).unwrap().items.len(), 6);
        let kinds: Vec<_> = list(&api, BOTH).unwrap().items.iter().filter_map(|i| i.kind).collect();
        assert_eq!((kinds.len(), kinds.iter().filter(|k| **k == 5).count()), (9, 3), "таблицы и документы вместе");
        let chosen = ["night", "hours", "club", "lisbon", "fund"].map(str::to_owned);
        google.lock(|g| g.picked = Some(chosen.into()));
        let mut d = Drive::default();
        d.fill(list(&api, DOC).unwrap());
        assert!(google.lock(|g| g.calls["list"]) > 1, "поддельный Google отдаёт страницы короче, чем просят");
        assert_eq!(d.account, "alex@example.com");
        assert_eq!(names(d.kids(ROOT)), ["Library Night", "Lisbon in April", "Opening Hours", "Reading Club"]);
        d.await_files(vec!["night".into(), "brief".into()]);
        assert!(d.is_short(), "только что выбранного файла в списке ещё нет");
        google.lock(|g| g.picked.as_mut().unwrap().insert("brief".into()));
        d.fill(list(&api, DOC).unwrap());
        assert!(d.has("brief") && !d.is_short());
        d.await_files(vec!["lost".into()]);
        assert!((0..10).filter(|_| d.is_short()).count() < 10, "вечно ждать не стоит");
        google.lock(|g| g.fail = Some((403, "Request had insufficient authentication scopes.".into())));
        assert_eq!(list(&api, DOC).err(), Some(ApiError::SignIn));
    }

    #[test]
    fn only_folders_with_documents_are_shown() {
        let mut d = Drive::default();
        d.fill(listing(&[
            ("b", "root", false),
            ("photos", "root", true),
            ("raw", "photos", true),
            ("work", "root", true),
            ("deep", "work", true),
            ("a", "deep", false),
            ("theirs", "hidden", true),
            ("c", "theirs", false),
            // Такого Google не пришлёт, но зависнуть на этом нельзя.
            ("x", "y", true),
            ("y", "x", true),
            ("z", "x", false),
        ]));
        assert_eq!(names(d.kids(ROOT)), ["THEIRS", "WORK", "B"]);
        assert!(!d.has("photos") && !d.has("raw"));
        assert!(d.path("z").len() < 1000);
        d.reveal("a");
        assert!(d.is_open("work") && d.is_open("deep") && !d.is_open("theirs"));
        d.reveal("c");
        assert!(d.is_open("theirs"));
        d.reveal("none");
        let again = Drive::from_text(&d.to_text()).unwrap();
        assert_eq!((again.items, again.open), (d.items, d.open));
        assert!(Drive::from_text("{}").is_none() && Drive::from_text("").is_none());
    }
}
