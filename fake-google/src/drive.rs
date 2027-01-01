//! Метаданные Drive и его журнал. Имена всегда берём из Docs и Sheets — в том числе после
//! создания и переименования через API. Позиция журнала непрозрачна для клиента.

use std::collections::{BTreeMap, BTreeSet};

use super::{DOC, Google, Refusal, SHEET, Value, bad, json, parse_query, text};

pub(super) const ROOT: &str = "my-drive-id";
const FOLDER: &str = "application/vnd.google-apps.folder";
const SHORTCUT: &str = "application/vnd.google-apps.shortcut";
const PAGE: usize = 3;

type Query = BTreeMap<String, String>;

#[derive(Default)]
pub struct Drive {
    pub folders: BTreeMap<String, String>,
    pub parents: BTreeMap<String, String>,
    pub shared: BTreeSet<String>,
    pub read_only: BTreeSet<String>,
    pub no_download: BTreeSet<String>,
    pub no_copy: BTreeSet<String>,
    pub unknown_permissions: BTreeSet<String>,
    pub trashed: BTreeSet<String>,
    pub shortcuts: BTreeMap<String, String>,
    pub incomplete_search: bool,
    pub repeat_page: bool,
    /// Отклонить следующий запрос к журналу, например из-за недействительного pageToken.
    pub refuse_changes: Option<Refusal>,
    last: BTreeMap<String, Value>,
    log: Vec<String>,
}

impl Drive {
    pub(super) fn samples(&mut self) {
        for (id, name) in [("library", "Library"), ("events", "Events"), ("travel", "Travel"), ("empty", "Empty")] {
            self.folders.insert(id.into(), name.into());
        }
        for (id, parent) in [
            ("hours", "library"),
            ("club", "library"),
            ("events", "library"),
            ("night", "events"),
            ("fund", "events"),
            ("schedule", "events"),
            ("travel", "outside"),
            ("lisbon", "travel"),
        ] {
            self.parents.insert(id.into(), parent.into());
        }
        self.shared.extend(["travel", "lisbon", "costs"].map(str::to_owned));
        self.read_only.extend(["lisbon", "costs"].map(str::to_owned));
        self.shortcuts.insert("shortcut".into(), "night".into());
    }
}

fn param<'a>(q: &'a Query, key: &str) -> &'a str {
    q.get(key).map_or("", String::as_str)
}

fn offset(q: &Query, prefix: &str) -> Result<usize, Refusal> {
    param(q, "pageToken").strip_prefix(prefix).and_then(|s| s.parse().ok()).ok_or((400, "Invalid page token".into()))
}

impl Google {
    fn metadata(&self) -> BTreeMap<String, Value> {
        let docs = self.docs.iter().map(|(id, d)| (id, &d.title, DOC));
        let sheets = self.sheets.iter().map(|(id, b)| (id, &b.title, SHEET));
        let folders = self.drive.folders.iter().map(|(id, name)| (id, name, FOLDER));
        let shortcuts = self.drive.shortcuts.iter().map(|(id, target)| (id, target, SHORTCUT));
        let mut files = BTreeMap::new();
        for (id, name, mime) in docs.chain(sheets).chain(folders).chain(shortcuts) {
            if !self.is_allowed(id) {
                continue;
            }
            let owned = !self.drive.shared.contains(id);
            let parent = self.drive.parents.get(id).map(String::as_str).or(owned.then_some(ROOT));
            let parents = Value::Array(parent.into_iter().map(Value::from).collect());
            let trashed = std::iter::successors(Some(id), |id| self.drive.parents.get(*id))
                .take(self.drive.parents.len() + 1)
                .any(|id| self.drive.trashed.contains(id));
            let file = json!({
                "id": id.clone(), "name": name.clone(), "mimeType": mime, "parents": parents,
                "ownedByMe": owned, "trashed": trashed,
                "capabilities": { "canEdit": !self.drive.read_only.contains(id) }
            });
            files.insert(id.clone(), file);
        }
        files
    }

    pub(super) fn catalog(&self, q: &Query) -> Result<Value, Refusal> {
        let fields = param(q, "fields");
        if param(q, "corpora") != "user" || !fields.contains("incompleteSearch") || !fields.contains("capabilities(canEdit)") {
            return bad("Invalid file query");
        }
        let Some(kinds) = param(q, "q").strip_prefix("trashed = false and (").and_then(|q| q.strip_suffix(')')) else {
            return bad("Invalid Value");
        };
        let asked = |kind: &str| kinds.split(" or ").any(|k| k == format!("mimeType = '{kind}'"));
        if !asked(FOLDER) || asked(SHORTCUT) {
            return bad("Invalid file types");
        }
        let from = if q.contains_key("pageToken") { offset(q, "files+")? } else { 0 };
        let all = self.metadata();
        // Отбор после разбивки: даже пустая страница может оказаться не последней.
        // Перекрытие на один файл имитирует сдвиг списка между запросами.
        let mut page = Vec::new();
        let next = from.saturating_add(PAGE);
        for file in all.values().take(next).skip(from.saturating_sub(1)) {
            if file.get("trashed").and_then(Value::as_bool) == Some(false) && asked(&text(file, "mimeType")) {
                page.push(file.clone());
            }
        }
        let files = Value::Array(page);
        if self.drive.incomplete_search {
            return Ok(json!({ "files": files, "incompleteSearch": true }));
        }
        Ok(if next < all.len() {
            let next = if self.drive.repeat_page { PAGE } else { next };
            json!({ "files": files, "nextPageToken": format!("files+{next}") })
        } else {
            json!({ "files": files, "incompleteSearch": false })
        })
    }

    /// В тестах могут менять файлы прямо под блокировкой, не вызывая API.
    fn record_changes(&mut self) {
        let now = self.metadata();
        let drive = &mut self.drive;
        for (id, file) in &now {
            if drive.last.get(id) != Some(file) {
                drive.log.push(id.clone());
            }
        }
        drive.log.extend(drive.last.keys().filter(|id| !now.contains_key(*id)).cloned());
        drive.last = now;
    }

    pub(super) fn start_page_token(&mut self, query: &str) -> Result<Value, Refusal> {
        self.count("startPageToken");
        if param(&parse_query(query), "supportsAllDrives") != "true" {
            return bad("Invalid startPageToken query");
        }
        self.record_changes();
        Ok(json!({ "startPageToken": format!("changes+{}", self.drive.log.len()) }))
    }

    pub(super) fn changes(&mut self, query: &str) -> Result<Value, Refusal> {
        self.count("changes");
        if let Some(e) = self.drive.refuse_changes.take() {
            return Err(e);
        }
        let q = parse_query(query);
        let fields = param(&q, "fields");
        if param(&q, "includeRemoved") != "true"
            || !fields.contains("newStartPageToken")
            || !fields.contains("capabilities(canEdit)")
        {
            return bad("Invalid changes query");
        }
        let from = offset(&q, "changes+")?;
        self.record_changes();
        let log = &self.drive.log;
        if from > log.len() {
            return bad("Invalid page token");
        }
        let change = |id: &String| match self.drive.last.get(id) {
            Some(file) => json!({ "changeType": "file", "fileId": id.clone(), "removed": false, "file": file.clone() }),
            None => json!({ "changeType": "file", "fileId": id.clone(), "removed": true }),
        };
        let changes = Value::Array(log.iter().skip(from).take(PAGE).map(change).collect());
        Ok(if from == log.len() {
            json!({ "newStartPageToken": format!("changes+{from}") })
        } else if from + PAGE < log.len() {
            let next = if self.drive.repeat_page { from } else { from + PAGE };
            json!({ "changes": changes, "nextPageToken": format!("changes+{next}") })
        } else {
            json!({ "changes": changes, "newStartPageToken": format!("changes+{}", log.len()) })
        })
    }
}
