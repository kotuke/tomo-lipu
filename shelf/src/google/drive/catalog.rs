//! Диск с доступом к метаданным. Для поиска нужен весь каталог, а не только раскрытые папки.
//! Содержимое документов сюда не попадает. Журнал и его позиция живут только до смены ключа.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::{Api, ApiError, Item, Listing, ROOT, Value, ask, escape};
use crate::tr;

const FOLDER: &str = "application/vnd.google-apps.folder";
const FIELDS: &str = "id,name,mimeType,parents,ownedByMe,trashed,capabilities(canEdit)";
// Область user, а не allDrives: видимые пользователю файлы, без обхода всех общих дисков.
const OPTIONS: &str = "spaces=drive&supportsAllDrives=true&includeItemsFromAllDrives=true&pageSize=1000";
// В идентификаторах Google нет двоеточия. Идентификаторы разделов не зависят от языка.
const MINE: &str = "google:mine";
const SHARED: &str = "google:shared";

pub(super) fn sections() -> [(&'static str, &'static str); 2] {
    [(MINE, tr!("My Drive")), (SHARED, tr!("Shared with me"))]
}

type Mime = (&'static str, usize);

#[derive(Default)]
pub(in crate::google) struct Catalog {
    mimes: Vec<Mime>,
    account: String,
    root: String,
    token: String,
    // Храним даже пустые папки и исходные parents: позже может появиться и ребёнок, и родитель.
    files: BTreeMap<String, Entry>,
}

struct Entry {
    item: Item,
    owned: bool,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn required<'a>(v: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    let value = text(v, key);
    if value.is_empty() { Err(ApiError::Busy) } else { Ok(value) }
}

/// В сокращённом ответе у пустой страницы может остаться только позиция журнала.
fn rows<'a>(page: &'a Value, key: &str) -> Result<&'a [Value], ApiError> {
    match page.get(key) {
        Some(Value::Array(rows)) => Ok(rows),
        None if !text(page, "nextPageToken").is_empty() || !text(page, "newStartPageToken").is_empty() => Ok(&[]),
        _ => Err(ApiError::Busy),
    }
}

impl Catalog {
    pub(in crate::google) fn list(&mut self, api: &Api, mimes: &[Mime]) -> Result<Listing, ApiError> {
        let drive = format!("{}/drive/v3", api.hosts.drive);
        if self.token.is_empty() || self.mimes != mimes || !self.update(api, &drive)? {
            // Если и полный список оборвётся, к отвергнутой позиции уже не возвращаемся.
            self.token.clear();
            *self = Self::read(api, &drive, mimes)?;
        }
        Ok(self.listing())
    }

    fn read(api: &Api, drive: &str, mimes: &[Mime]) -> Result<Self, ApiError> {
        let about = ask(api, &format!("{drive}/about?fields=user"))?;
        let root = ask(api, &format!("{drive}/files/root?fields=id"))?;
        // До первой страницы: то, что поменяется во время обхода, попадёт в следующее обновление.
        let start = ask(api, &format!("{drive}/changes/startPageToken?supportsAllDrives=true&fields=startPageToken"))?;
        let mut catalog = Self {
            account: about.get("user").map(|u| text(u, "emailAddress")).unwrap_or_default().into(),
            root: required(&root, "id")?.into(),
            token: required(&start, "startPageToken")?.into(),
            mimes: mimes.to_vec(),
            files: BTreeMap::new(),
        };
        // Ярлыки не документы. Их цели, если доступны, приходят под собственными id.
        let mut types = vec![format!("mimeType = '{FOLDER}'")];
        types.extend(mimes.iter().map(|(m, _)| format!("mimeType = '{m}'")));
        let q = escape(&format!("trashed = false and ({})", types.join(" or ")));
        let fields = escape(&format!("nextPageToken,incompleteSearch,files({FIELDS})"));
        let url = format!("{drive}/files?corpora=user&{OPTIONS}&q={q}&fields={fields}");
        let mut page = String::new();
        let mut seen = HashSet::new();
        loop {
            let found = ask(api, &format!("{url}{page}"))?;
            if found.get("incompleteSearch").and_then(Value::as_bool) == Some(true) {
                return Err(ApiError::Busy);
            }
            for file in rows(&found, "files")? {
                if let Some(entry) = catalog.entry(file)? {
                    catalog.files.insert(entry.item.id.clone(), entry);
                }
            }
            let next = text(&found, "nextPageToken");
            if next.is_empty() {
                return Ok(catalog);
            }
            if !seen.insert(next.to_owned()) {
                return Err(ApiError::Busy);
            }
            page = format!("&pageToken={}", escape(next));
        }
    }

    /// `false`: позиция журнала больше не годится или поменялся доступ к целому диску.
    fn update(&mut self, api: &Api, drive: &str) -> Result<bool, ApiError> {
        let fields = escape(&format!("nextPageToken,newStartPageToken,changes(changeType,removed,fileId,file({FIELDS}))"));
        let url = format!("{drive}/changes?{OPTIONS}&includeRemoved=true&fields={fields}");
        let mut token = self.token.clone();
        let mut seen = HashSet::new();
        let mut changes = BTreeMap::new();
        while seen.insert(token.clone()) {
            let found = match ask(api, &format!("{url}&pageToken={}", escape(&token))) {
                Err(ApiError::Refused(_) | ApiError::Missing) => return Ok(false),
                other => other?,
            };
            for change in rows(&found, "changes")? {
                if text(change, "changeType") == "drive" {
                    return Ok(false);
                }
                let id = required(change, "fileId")?;
                let entry = if change.get("removed").and_then(Value::as_bool) == Some(true) {
                    None
                } else {
                    let file = change.get("file").ok_or(ApiError::Busy)?;
                    if text(file, "id") != id {
                        return Err(ApiError::Busy);
                    }
                    self.entry(file)?
                };
                changes.insert(id.to_owned(), entry);
            }
            token = text(&found, "nextPageToken").into();
            if !token.is_empty() {
                continue;
            }
            // При сбое посередине ни позиция, ни каталог не сдвигаются.
            self.token = required(&found, "newStartPageToken")?.into();
            for (id, entry) in changes {
                if let Some(entry) = entry {
                    self.files.insert(id, entry);
                } else {
                    self.files.remove(&id);
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn entry(&self, file: &Value) -> Result<Option<Entry>, ApiError> {
        let id = required(file, "id")?;
        if id == self.root || matches!(id, MINE | SHARED) || file.get("trashed").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        let mime = required(file, "mimeType")?;
        let folder = mime == FOLDER;
        let kind = self.mimes.iter().find(|(m, _)| *m == mime).map(|(_, kind)| *kind);
        if !folder && kind.is_none() {
            return Ok(None);
        }
        let parent = file.get("parents").and_then(Value::as_array).and_then(|p| p.first()).and_then(Value::as_str);
        let can_edit = file.get("capabilities").and_then(|v| v.get("canEdit")).and_then(Value::as_bool);
        Ok(Some(Entry {
            owned: file.get("ownedByMe").and_then(Value::as_bool) == Some(true),
            item: Item {
                id: id.into(),
                name: required(file, "name")?.into(),
                parent: parent.unwrap_or_default().into(),
                folder,
                kind,
                can_edit: can_edit.unwrap_or(false),
            },
        }))
    }

    fn listing(&self) -> Listing {
        let mut items = Vec::with_capacity(self.files.len() + 2);
        for (id, name) in sections() {
            items.push(Item::new(id.into(), name.into(), ROOT.into(), true));
        }
        // Сначала связываем реальные папки, даже когда владельцы ребёнка и родителя разные.
        // Если цепочка оборвалась, её верхушка определяет раздел для всей ветки.
        let cuts = self.cycles();
        for (id, file) in &self.files {
            let mut item = file.item.clone();
            if cuts.contains(id) || !self.files.get(&item.parent).is_some_and(|p| p.item.folder) {
                item.parent = if item.parent == self.root || file.owned { MINE } else { SHARED }.into();
            }
            items.push(item);
        }
        Listing::new(self.account.clone(), items)
    }

    /// По одной папке из каждого цикла в некорректном ответе поднимаем в корень раздела.
    fn cycles(&self) -> HashSet<&String> {
        let mut cuts = HashSet::new();
        let mut visited = HashMap::new();
        for id in self.files.keys() {
            let mut at = id;
            while let Some(folder) = self.files.get(at).filter(|f| f.item.folder) {
                if let Some(start) = visited.get(at) {
                    if *start == id {
                        cuts.insert(at);
                    }
                    break;
                }
                visited.insert(at, id);
                at = &folder.item.parent;
            }
        }
        cuts
    }
}
