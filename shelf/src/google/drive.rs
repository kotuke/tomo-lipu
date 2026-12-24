//! Папки и документы для дерева в боковой панели: аккаунта на Google Диске или iCloud Drive.
//!
//! Список приходит целиком и хранится рядом с документами: дерево видно сразу после запуска и без сети.

use std::collections::{BTreeSet, HashMap};

use rune::rune_json::{self, Value, json};

use super::net::{Api, ApiError, escape};

/// Верхний уровень Диска и раздел с чужими файлами. С идентификаторами Google не совпадут.
pub const ROOT: &str = "";
pub const SHARED: &str = "*";
/// Как часто обновляем список сам по себе и как скоро пробуем снова после сбоя.
pub(crate) const EVERY: f64 = 180.0;
pub(crate) const AGAIN: f64 = 30.0;
/// Глубже вложенность не разбираем: Google не даёт больше ста уровней.
const DEEPEST: usize = 100;
const FOLDER: &str = "application/vnd.google-apps.folder";
const VERSION: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// Пусто, если Google не назвал папку.
    parent: String,
    pub folder: bool,
    mine: bool,
}

impl Item {
    pub(crate) fn new(id: String, name: String, parent: String, folder: bool) -> Self {
        Self { id, name, parent, folder, mine: true }
    }
}

pub(crate) struct Listing {
    account: String,
    items: Vec<Item>,
}

impl Listing {
    pub(crate) fn new(account: String, items: Vec<Item>) -> Self {
        Self { account, items }
    }
}

pub(super) fn list(api: &Api, mime: &str) -> Result<Listing, ApiError> {
    // Вход, сделанный до появления дерева, такого доступа не даёт: помогает только новый вход.
    let ask = |url: &str| {
        api.get(url).map_err(|e| match e {
            ApiError::Denied(why) if why.contains("insufficient authentication scopes") => ApiError::SignIn,
            e => e,
        })
    };
    let drive = format!("{}/drive/v3", api.hosts.drive);
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let about = ask(&format!("{drive}/about?fields=user"))?;
    let account = about.get("user").map(|u| text(u, "emailAddress")).unwrap_or_default();
    let query = escape(&format!("trashed = false and (mimeType = '{mime}' or mimeType = '{FOLDER}')"));
    let fields = escape("nextPageToken,files(id,name,mimeType,parents,ownedByMe)");
    let mut items = Vec::new();
    let mut page = String::new();
    loop {
        let found = ask(&format!("{drive}/files?pageSize=1000&q={query}&fields={fields}{page}"))?;
        for f in found.get("files").and_then(Value::as_array).into_iter().flatten() {
            items.push(Item {
                id: text(f, "id"),
                name: text(f, "name"),
                parent: f.get("parents").and_then(|p| p.as_array()?.first()?.as_str()).unwrap_or_default().to_owned(),
                folder: text(f, "mimeType") == FOLDER,
                mine: f.get("ownedByMe").and_then(Value::as_bool).unwrap_or(false),
            });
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
    pub account: String,
    items: Vec<Item>,
    /// Номер в `items` по идентификатору.
    places: HashMap<String, usize>,
    /// Содержимое папок, уже в том порядке, в котором его показывать.
    kids: HashMap<String, Vec<usize>>,
    /// Раскрытые папки, книги с несколькими листами и раздел `SHARED`.
    open: BTreeSet<String>,
    /// Список уже приходил, хотя бы в прошлый раз.
    pub loaded: bool,
    pub trouble: Option<ApiError>,
    pub(crate) busy: bool,
    pub(crate) next: f64,
}

impl Drive {
    pub(crate) fn fill(&mut self, l: Listing) {
        self.account = l.account;
        self.items = l.items;
        self.loaded = true;
        self.arrange();
        // Папка могла исчезнуть, а помнить о ней вечно незачем.
        let known = &self.places;
        self.open.retain(|id| id == SHARED || known.contains_key(id));
    }

    fn arrange(&mut self) {
        self.index();
        // Оставляем только папки, в глубине которых есть документы: на Диске полно папок с фото.
        let mut kept = vec![false; self.items.len()];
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
            let home = match self.folder_of(i) {
                Some(p) => self.items[p].id.clone(),
                // Сам корень Диска Google в списке не отдаёт.
                None if self.items[i].mine => ROOT.to_owned(),
                None => SHARED.to_owned(),
            };
            self.kids.entry(home).or_default().push(i);
        }
        for list in self.kids.values_mut() {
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
        std::iter::successors(first, |i| self.folder_of(*i)).take(DEEPEST).map(|i| &self.items[i])
    }

    pub fn kids(&self, folder: &str) -> impl Iterator<Item = &Item> {
        self.kids.get(folder).into_iter().flatten().map(|i| &self.items[*i])
    }

    pub fn has(&self, id: &str) -> bool {
        self.places.contains_key(id)
    }

    /// Документы, в названии которых есть `lower`.
    pub fn found(&self, lower: &str) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |f| !f.folder && f.name.to_lowercase().contains(lower))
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
        let Some(i) = self.places.get(id) else { return };
        let mut path: Vec<_> = self.above(id).map(|f| f.id.clone()).collect();
        let top = path.last().and_then(|id| self.places.get(id)).unwrap_or(i);
        if !self.items[*top].mine {
            path.push(SHARED.into());
        }
        self.open.extend(path);
    }

    pub(crate) fn to_text(&self) -> String {
        let item = |f: &Item| json!([f.id.clone(), f.name.clone(), f.parent.clone(), f.folder, f.mine]);
        let open = self.open.iter().map(|id| id.clone().into()).collect();
        json!({
            "version": VERSION,
            "account": self.account.clone(),
            "loaded": self.loaded,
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
                mine: v.get(4)?.as_bool()?,
            })
        };
        let mut drive = Self {
            account: v.get("account")?.as_str()?.to_owned(),
            loaded: v.get("loaded")?.as_bool()?,
            items: v.get("items")?.as_array()?.iter().map(item).collect::<Option<_>>()?,
            open: v.get("open")?.as_array()?.iter().map(|id| id.as_str().map(str::to_owned)).collect::<Option<_>>()?,
            ..Default::default()
        };
        drive.arrange();
        Some(drive)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const DOC: &str = "application/vnd.google-apps.document";

    pub(crate) fn listing(items: &[(&str, &str, bool, bool)]) -> Listing {
        let item = |(id, parent, folder, mine): &(&str, &str, bool, bool)| Item {
            id: (*id).into(),
            name: id.to_uppercase(),
            parent: (*parent).into(),
            folder: *folder,
            mine: *mine,
        };
        Listing { account: "alex@example.com".into(), items: items.iter().map(item).collect() }
    }

    fn names<'a>(items: impl Iterator<Item = &'a Item>) -> Vec<&'a str> {
        items.map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn the_whole_drive_comes_page_by_page() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_drive);
        let api = Api::local(google.port);
        let mut d = Drive::default();
        d.fill(list(&api, DOC).unwrap());
        assert!(google.lock(|g| g.calls["list"]) > 1, "поддельный Google отдаёт страницы короче, чем просят");
        assert_eq!(d.account, "alex@example.com");
        assert_eq!(names(d.kids(ROOT)), ["Library", "Travel", "Studio brief"]);
        assert_eq!(names(d.kids("library")), ["Events", "Opening Hours"]);
        assert_eq!(names(d.kids(SHARED)), ["Reading Club"]);
        assert_eq!(d.path("night"), "Library / Events");
        google.lock(|g| g.fail = Some((403, "Request had insufficient authentication scopes.".into())));
        assert_eq!(list(&api, DOC).err(), Some(ApiError::SignIn));
    }

    #[test]
    fn only_folders_with_documents_are_shown() {
        let mut d = Drive::default();
        d.fill(listing(&[
            ("b", "root", false, true),
            ("photos", "root", true, true),
            ("raw", "photos", true, true),
            ("work", "root", true, true),
            ("deep", "work", true, true),
            ("a", "deep", false, true),
            ("theirs", "hidden", true, false),
            ("c", "theirs", false, false),
            // Такого Google не пришлёт, но зависнуть на этом нельзя.
            ("x", "y", true, true),
            ("y", "x", true, true),
            ("z", "x", false, true),
        ]));
        assert_eq!(names(d.kids(ROOT)), ["WORK", "B"]);
        assert_eq!(names(d.kids(SHARED)), ["THEIRS"]);
        assert!(!d.has("photos") && !d.has("raw"));
        assert!(d.path("z").len() < 1000);
        d.reveal("a");
        assert!(d.is_open("work") && d.is_open("deep") && !d.is_open(SHARED));
        d.reveal("c");
        assert!(d.is_open("theirs") && d.is_open(SHARED));
        d.reveal("none");
        let again = Drive::from_text(&d.to_text()).unwrap();
        assert_eq!((again.items, again.open), (d.items, d.open));
        assert!(Drive::from_text("{}").is_none() && Drive::from_text("").is_none());
    }
}
