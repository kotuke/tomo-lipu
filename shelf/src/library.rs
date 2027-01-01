//! Полка документов: список, поиск, переименование и автосохранение в файлы.
//!
//! Один документ это один JSON-файл. Запись идёт во временный файл с последующим переименованием,
//! поэтому сбой посреди сохранения оставляет на диске прежнюю целую версию.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rune::rune_json::{self, Value, json};
use rune::{Icon, TextEdit, Tx, WakeKey, WindowPlacement};

use crate::find::Find;
use crate::google::{Cloud, Drive, Google, Link, Opened, Wish};
use crate::icloud::{FileLink, Icloud, Joining, Putting, Upload, extension};
use crate::ooxml::Losses;
use crate::storage::{Home, LibraryStorage, optional};
use crate::tr;
use crate::updates::{Feed, Updates};

const VERSION: i64 = 1;
/// Пауза в работе, после которой правки уходят на диск.
const IDLE: f64 = 0.4;
/// Дольше этого непрерывная работа без записи не идёт.
const LONGEST: f64 = 2.0;
const RETRY: f64 = 5.0;
const SAVE: WakeKey = WakeKey::new(0x5341_5645);
/// Размер и место окна. Не `.json`, чтобы полка не приняла файл за документ.
const WINDOW_FILE: &str = "window.state";
/// Какие предложения подключить облако пользователь убрал, по одному в строке.
const OFFERS_FILE: &str = "hidden-offers.state";
/// Список файлов Google Диска. Пока файл лежит на месте, Google считается подключённым.
const DRIVE_FILE: &str = "google.state";
/// Список всего Диска, который хранили версии до 0.1.7. Доступа к нему у приложения больше нет.
const OLD_DRIVE_FILE: &str = "drive.state";

/// Вид документа и форматы, в которых он живёт. У приложений Томо Липу вид один, но окно может
/// держать и несколько: тогда содержимое это `enum`, а виды перечислены в [`Body::KINDS`].
#[derive(Clone, Copy)]
pub struct Kind {
    pub ext: &'static str,
    pub also: &'static [&'static str],
    pub format: &'static str,
    pub copies: &'static [(&'static str, &'static str)],
    pub old: &'static [(&'static str, &'static str)],
    pub foreign: Option<Foreign>,
    /// Пункт меню, который создаёт такой документ. Пусто, если такие файлы только открываем.
    pub new_doc: &'static str,
    /// Значок и его цвет. Нужен, когда в одном списке лежат документы разных видов.
    pub icon: Option<(&'static Icon, u32)>,
    /// Такой же документ в Google: тип файла и название продукта. `None`, если таких там не бывает.
    pub google: Option<(&'static str, &'static str)>,
}

impl Kind {
    fn takes(&self, ext: &str) -> bool {
        self.is_native(ext) || self.copies.iter().chain(self.old).any(|(e, _)| e.eq_ignore_ascii_case(ext))
    }

    /// Файл с таким расширением правится на месте.
    fn is_native(&self, ext: &str) -> bool {
        [self.ext].iter().chain(self.also).any(|e| e.eq_ignore_ascii_case(ext))
    }
}

/// Содержимое документа: таблица, текст или заметка.
pub trait Body: Default + 'static {
    /// Тот же документ, каким он лежит в Google.
    type Cloud: Cloud<Self>;

    /// Меняется вместе с тем, что попадёт в файл.
    fn revision(&self) -> u64;
    /// Прежде чем записать документ, сохраняет данные, на которые он ссылается.
    /// При ошибке документ не сериализуем, предыдущая версия остаётся на диске.
    fn prepare_save(&self) -> io::Result<()> {
        Ok(())
    }
    fn save(&self) -> Value;
    /// `None`, если данные повреждены: такой файл остаётся на диске нетронутым.
    fn load(v: &Value) -> Option<Self>;
    fn preview(&self) -> String;
    /// `lower` уже в нижнем регистре.
    fn contains(&self, lower: &str) -> bool;

    /// Расширение и название формата, в котором документ уходит в другие программы и приходит из них.
    const EXT: &'static str;
    /// Другие расширения того же формата: такие файлы открываем, но сами не создаём.
    const ALSO: &'static [&'static str] = &[];
    const FORMAT: &'static str;
    /// Форматы, где помещается не всё, что умеет документ: расширение и название. Такой файл открывается
    /// копией, а сохранить в него можно через Export.
    const COPIES: &'static [(&'static str, &'static str)] = &[];
    /// Форматы прежних программ: такой файл открывается копией, а сохранять в него незачем.
    const OLD: &'static [(&'static str, &'static str)] = &[];
    fn import_copy(_ext: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        Self::import(bytes)
    }
    fn export_copy(&self, _ext: &str) -> Result<Vec<u8>, String> {
        self.export("")
    }
    /// Документы из файла: у книги с несколькими листами их несколько. Ошибка это текст для пользователя.
    fn import(bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String>;
    fn export(&self, title: &str) -> Result<Vec<u8>, String>;

    /// Чужой формат, который нужная программа умеет переводить в наш.
    const FOREIGN: Option<Foreign> = None;
    /// Файл `original` с правками этого документа. Всё, чего приложение не показывает, остаётся в нём
    /// как было. Правка, которую так внести нельзя, возвращает ошибку для пользователя.
    fn update(&self, original: Vec<u8>, place: &str) -> Result<Vec<u8>, String>;
    /// Какие части документа уже известны файлу. Нужно, только если содержимого для этого мало: по нему,
    /// например, не видно, что строку вставили, а не переписали все нижние.
    fn shape(&self) -> Option<Value> {
        None
    }
    /// Файл стал таким, каким документ был, когда отдавал `shape`.
    fn synced(&mut self, _shape: &Value) {}
    /// Документ сохранила версия, которая видела в файле меньше нынешней: файл нужно перечитать.
    fn is_outdated(&self) -> bool {
        false
    }
    /// Приводит открытый документ в порядок после правки в поле ввода. `true`, если вид изменился.
    fn mend(&mut self) -> bool {
        false
    }
    /// Место `place` этого документа отдельно. Прежние версии открывали каждый лист книги своим
    /// документом, и с целой книгой такой документ сравнивают по его листу.
    fn part(self, _place: &str) -> Self {
        self
    }
    /// Одинаковое ли содержимое: так проверяется файл перед записью.
    fn is_same(&self, other: &Self) -> bool;

    /// Виды документов, которые бывают на одной полке.
    const KINDS: &'static [Kind] = &[Kind {
        ext: Self::EXT,
        also: Self::ALSO,
        format: Self::FORMAT,
        copies: Self::COPIES,
        old: Self::OLD,
        foreign: Self::FOREIGN,
        new_doc: "New Document",
        icon: None,
        google: if <Self::Cloud as Cloud<Self>>::MIME.is_empty() {
            None
        } else {
            Some((<Self::Cloud as Cloud<Self>>::MIME, <Self::Cloud as Cloud<Self>>::PRODUCT))
        },
    }];
    /// Номер вида в [`Body::KINDS`].
    fn kind(&self) -> usize {
        0
    }
    /// Расширение и название формата, под которыми сохраняется этот документ.
    fn format(&self) -> (&'static str, &'static str) {
        let k = &Self::KINDS[self.kind()];
        (k.ext, k.format)
    }
    /// Название продукта Google, где живут такие документы: «Google Docs».
    fn product(&self) -> Option<&'static str> {
        Self::KINDS[self.kind()].google.map(|(_, name)| name)
    }
    /// Какие файлы Google открывает приложение: тип и номер вида.
    fn mimes() -> Vec<(&'static str, usize)> {
        Self::KINDS.iter().enumerate().filter_map(|(i, k)| Some((k.google?.0, i))).collect()
    }
    fn blank(_kind: usize) -> Self {
        Self::default()
    }

    /// Вид, который открывает файлы с таким расширением.
    fn kind_of(ext: &str) -> Option<usize> {
        Self::KINDS.iter().position(|k| k.takes(ext))
    }
    /// Всё, что приложение открывает само.
    fn extensions() -> Vec<&'static str> {
        let all = |k: &Kind| [k.ext].into_iter().chain(k.also.iter().copied()).chain(k.copies.iter().chain(k.old).map(|(ext, _)| *ext)).collect::<Vec<_>>();
        Self::KINDS.iter().flat_map(all).collect()
    }
    /// Формат iWork и расширение, в которое его переводят. Переводят его программы Apple.
    fn foreign(ext: &str) -> Option<(Foreign, &'static str)> {
        let kinds = Self::KINDS.iter().filter(|_| cfg!(target_os = "macos"));
        kinds.filter_map(|k| Some((k.foreign?, k.ext))).find(|(f, _)| f.ext == ext)
    }
    /// Название формата, если файл с таким расширением открывается копией.
    fn copy_format(ext: &str) -> Option<&'static str> {
        Self::KINDS.iter().flat_map(|k| k.copies.iter().chain(k.old)).find(|(e, _)| e.eq_ignore_ascii_case(ext)).map(|(_, name)| *name)
    }
    /// Документы из файла с расширением `ext`.
    fn import_file(ext: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        if Self::copy_format(ext).is_some() { Self::import_copy(ext, bytes) } else { Self::import(bytes) }
    }
}

/// Формат iWork. Описания у него нет, поэтому переводит его сама программа Apple.
#[derive(Clone, Copy)]
pub struct Foreign {
    pub ext: &'static str,
    pub app: &'static str,
    pub bundle: &'static str,
    /// Название формата в словаре AppleScript этой программы.
    pub format: &'static str,
}

pub struct Imported<B> {
    /// Уточнение к имени файла, когда документов в нём несколько.
    pub name: Option<String>,
    /// Место внутри файла: у книги это лист.
    pub place: String,
    pub body: B,
    /// Что не перенеслось.
    pub notes: Losses,
}

/// Сообщение поверх окна: чем закончилось открытие или сохранение файла.
pub struct Notice {
    pub title: String,
    pub lines: Vec<String>,
}

/// Только незавершённая правка имеет другой формат. Старые клиенты не должны
/// принять её за обычный документ с ожидающей отправки версией.
const DRAFT: i64 = 2;

enum Hold {
    Editing { before: Value, revision: u64 },
    Review { before: Value, pending: bool, asking: bool },
    /// Решение уже принято, но до записи на диск отправлять его рано.
    Committing,
}

pub struct Doc<B: Body> {
    hold: Option<Hold>,
    /// Имя файла без расширения.
    pub id: String,
    pub title: String,
    /// Миллисекунды от начала эпохи Unix.
    pub modified: i64,
    /// Файл Google, с которым документ связан.
    pub link: Option<Link<B::Cloud>>,
    /// Копия из каталога Google, даже после отключения синхронизации.
    pub from_catalog: bool,
    /// Не теряем происхождение после отвязки, смены аккаунта или потери права записи.
    pub(crate) from_google: bool,
    /// Исходно скачан, а не создан пользователем на этом компьютере.
    pub(crate) downloaded: bool,
    /// Только для очистки после перезапуска. Link.clean должен остаться пустым
    /// до обычной сверки с Google, иначе можно пропустить ожидающие отправки правки.
    pub(crate) confirmed_download: Option<u64>,
    /// Файл в iCloud Drive, который документ правит на месте.
    pub file: Option<FileLink>,
    pub(crate) locked: Option<crate::icloud::locked::Session>,
    /// Первая отправка: до ответа сервера нельзя ни считать файл своим, ни забывать путь.
    pub(crate) upload: Option<Upload>,
    pub(crate) body: B,
    /// Версия содержимого, которую полка уже заметила.
    pub(crate) seen: u64,
    pub(crate) dirty: bool,
    /// Файл уже отправлен в корзину: запись вернула бы его обратно.
    pub(crate) leaving: bool,
}

impl<B: Body> Doc<B> {
    pub fn new(id: impl Into<String>, title: impl Into<String>, modified: i64, body: B) -> Self {
        let seen = body.revision();
        Self {
            hold: None, id: id.into(), title: title.into(), modified, link: None, from_catalog: false,
            from_google: false, downloaded: false, confirmed_download: None, file: None, locked: None, upload: None,
            body, seen, dirty: true, leaving: false,
        }
    }

    /// Загружен из Google или синхронизировался с ним, даже если уже стал отдельной копией.
    pub fn google_origin(&self) -> bool {
        self.downloaded || self.from_google || self.from_catalog || self.link.is_some()
    }

    pub(crate) fn held(&self) -> bool {
        self.hold.is_some()
    }

    /// Незавершённые изменения с прошлого запуска или после обрыва ответа.
    pub fn needs_review(&self) -> bool {
        matches!(self.hold, Some(Hold::Review { .. }))
    }

    pub(crate) fn reviewing(&self) -> bool {
        matches!(self.hold, Some(Hold::Review { asking: true, .. }))
    }

    pub(crate) fn show_review(&mut self, show: bool) {
        if let Some(Hold::Review { asking, .. }) = &mut self.hold {
            *asking = show;
        }
    }

    /// В момент начала ответа в пути уже могла быть запись, например вставка
    /// строк. Обновляем и точку возврата, чтобы не применить вставку дважды.
    pub(crate) fn synced(&mut self, shape: &Value) {
        self.body.synced(shape);
        if let Some(Hold::Editing { before, .. } | Hold::Review { before, .. }) = &mut self.hold
            && let Some(mut body) = B::load(before)
        {
            body.synced(shape);
            *before = body.save();
        }
    }

    /// Ответ на запись, начатую до помощника, мог прийти уже после первой
    /// команды. Сверяем именно прежнюю ревизию с последним подтверждением.
    fn checkpoint(&self) -> Option<(&Value, bool)> {
        match self.hold.as_ref()? {
            Hold::Editing { before, revision } if self.body.revision() != *revision => {
                Some((before, self.file.as_ref().is_some_and(|l| l.clean != Some(*revision))))
            }
            Hold::Review { before, pending, .. } => Some((before, *pending)),
            _ => None,
        }
    }

    fn to_text(&self) -> String {
        let checkpoint = self.checkpoint();
        let version = if checkpoint.is_some() { DRAFT } else { VERSION };
        let mut v = json!({
            "version": version,
            "title": self.title.clone(),
            "modified": self.modified,
            "fromCatalog": self.from_catalog,
            "fromGoogle": self.google_origin(),
            "googleDownload": self.downloaded,
            "body": self.body.save(),
        });
        if let (Some((before, pending)), Some(fields)) = (checkpoint, v.as_object_mut()) {
            fields.push(("before".into(), before.clone()));
            fields.push(("pendingBefore".into(), pending.into()));
        }
        if let (Some(link), Some(fields)) = (&self.link, v.as_object_mut()) {
            fields.push(("google".into(), link.save::<B>()));
            if self.synced_download() {
                fields.push(("googleSynced".into(), true.into()));
            }
        }
        if let (Some(file), Some(fields)) = (&self.file, v.as_object_mut()) {
            fields.push(("file".into(), file.save(self.body.revision())));
        }
        if let (Some(upload), Some(fields)) = (&self.upload, v.as_object_mut()) {
            fields.push(("upload".into(), upload.save()));
        }
        v.to_string()
    }

    pub(crate) fn store(&mut self, folder: &Home) -> io::Result<()> {
        if self.leaving {
            return Err(io::ErrorKind::NotFound.into());
        }
        if self.password_protected() {
            self.dirty = false;
            return Ok(());
        }
        self.body.prepare_save()?;
        folder.write(&format!("{}.json", self.id), &self.to_text())?;
        self.dirty = false;
        if matches!(self.hold, Some(Hold::Committing)) {
            self.hold = None;
        }
        Ok(())
    }

    /// Проверка незавершённой записи перед восстановлением тем же декодером,
    /// которым полка будет открывать документ.
    pub fn is_record(id: &str, bytes: &[u8]) -> bool {
        std::str::from_utf8(bytes).ok().and_then(|text| Self::from_text(id, text)).is_some()
    }

    fn from_text(id: &str, text: &str) -> Option<Self> {
        let v = rune_json::parse_owned(text).ok()?;
        // Файл из будущей версии приложения не трогаем: перезапись потеряла бы новые поля.
        let hold = match v.get("version")?.as_i64()? {
            VERSION if v.get("before").is_none() => None,
            DRAFT => Some(Hold::Review {
                before: v.get("before")?.clone(), pending: v.get("pendingBefore")?.as_bool()?, asking: true,
            }),
            _ => return None,
        };
        let mut body = B::load(v.get("body")?)?;
        // Непонятную связь не отбрасываем вместе с ней: пусть файл останется как есть.
        let link = v.get("google").map(|g| Link::<B::Cloud>::load::<B>(g).ok_or(())).transpose().ok()?;
        if let Some(l) = &link {
            l.base.attach(&mut body);
        }
        let mut doc = Self::new(id, v.get("title")?.as_str()?, v.get("modified")?.as_i64()?, body);
        doc.hold = hold;
        doc.dirty = false;
        doc.from_catalog = v.get("fromCatalog").and_then(Value::as_bool).unwrap_or(false);
        doc.downloaded = v.get("googleDownload").and_then(Value::as_bool).unwrap_or(false);
        doc.from_google = link.is_some() || v.get("fromGoogle").and_then(Value::as_bool).unwrap_or(false);
        doc.link = link;
        if doc.downloaded && doc.link.is_some() && !doc.held() && v.get("googleSynced").and_then(Value::as_bool) == Some(true) {
            doc.confirmed_download = Some(doc.seen);
        }
        let seen = doc.seen;
        doc.file = v.get("file").map(|f| FileLink::load(f, seen).ok_or(())).transpose().ok()?;
        if let Some(l) = &mut doc.file {
            l.reread = doc.body.is_outdated();
        } else if doc.link.is_none() {
            doc.upload = v.get("upload").map(|u| Upload::load(u).ok_or(())).transpose().ok()?;
        }
        Some(doc)
    }
}

impl<B: Body> Deref for Doc<B> {
    type Target = B;

    fn deref(&self) -> &B {
        &self.body
    }
}

impl<B: Body> DerefMut for Doc<B> {
    fn deref_mut(&mut self) -> &mut B {
        &mut self.body
    }
}

pub struct Library<B: Body> {
    /// Никогда не пуст.
    pub docs: Vec<Doc<B>>,
    pub current: usize,
    pub(crate) more_results: usize,
    pub search: TextEdit,
    pub sidebar: bool,
    hidden_offers: Vec<Offer>,
    pub(crate) updates: Option<Updates>,
    pub find: Find,
    /// Поле с новым названием, пока документ переименовывают.
    pub title: TextEdit,
    pub renaming: bool,
    /// Документ, об удалении которого спрашивает окошко.
    pub confirm_delete: Option<String>,
    /// Документ, над которым открыто контекстное меню.
    pub menu_for: Option<String>,
    /// Что пошло не так с файлами: видно внизу боковой панели.
    pub problem: Option<String>,
    pub notice: Option<Notice>,
    /// Открыто окошко настроек.
    pub(crate) settings: bool,
    /// Над окном держат файл, который можно открыть.
    pub dropping: bool,
    /// `None` в тестах и снимках: тогда на диск ничего не пишется.
    pub(crate) folder: Option<Home>,
    pub(crate) connections: crate::icloud::Connections,
    /// `None` там же, где нет папки: без неё негде хранить и связь с Google.
    pub(crate) google: Option<Google<B::Cloud>>,
    pub(crate) icloud: Option<Icloud>,
    /// Сервер WebDAV: с файлами на нём работает тот же код, что и с iCloud.
    pub(crate) server: Option<Icloud>,
    pub(crate) protected: std::collections::VecDeque<crate::numbers_lock::Prompt>,
    pub(crate) joining: Joining,
    pub(crate) putting: Putting,
    /// `None`, пока Google не подключили.
    pub(crate) drive: Option<Drive>,
    pub(crate) drive_dirty: bool,
    pub(crate) controls: crate::privacy::Controls,
    /// Окошко объясняет, зачем нужен вход в Google, и ждёт согласия.
    pub(crate) asking: Option<Wish>,
    /// Файлы, которые сейчас скачиваются из Google.
    pub(crate) opening: Vec<String>,
    /// Файл, который нажали последним, и документ, открытый в ту минуту.
    pub(crate) wanted: Option<(String, String)>,
    /// Файлы из Google, которые ещё не положили на полку: сначала окно закончит начатую правку.
    pub(crate) arrived: Vec<(String, Opened<B::Cloud>)>,
    /// Приложение закрывают, но правки ещё уходят в Google: столько ждём.
    pub(crate) closing: Option<f64>,
    /// Документы, для которых в Google сейчас создаётся файл.
    pub(crate) creating: Vec<String>,
    /// Открытый документ изменился не из окна: ему нужно обновить свои поля.
    pub(crate) refreshed: bool,
    /// Последнее обычное положение окна, если его ещё не записали.
    placed: Option<WindowPlacement>,
    /// Окно сдвинули после прошлой проверки.
    moved: bool,
    first_change: Option<f64>,
    pub(crate) due: Option<f64>,
}

/// Предложение в боковой панели подключить облако.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Offer {
    Google,
    Icloud,
}

impl Offer {
    fn name(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Icloud => "icloud",
        }
    }
}

/// Переменная, которая подменяет папку с документами для проверок.
pub(crate) fn library_variable(app: &str) -> String {
    format!("{}_LIBRARY", app.to_uppercase().replace(' ', "_"))
}

/// Папка с документами. Переменная `<APP>_LIBRARY` подменяет её для проверок.
pub fn library_folder(app: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(library_variable(app)) {
        return Some(p.into());
    }
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("APPDATA")?).join(app));
    }
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support").join(app))
}

/// Где окно стояло в прошлый раз. `None` при первом запуске и если файл повреждён.
pub(crate) fn last_placement(folder: &Path) -> Option<WindowPlacement> {
    let v = rune_json::parse_owned(&fs::read_to_string(folder.join(WINDOW_FILE)).ok()?).ok()?;
    let int = |key: &str| v.get(key)?.as_i64();
    let size = |key: &str| u32::try_from(int(key)?).ok().filter(|n| *n > 0);
    Some(WindowPlacement {
        position: (int("x")?.try_into().ok()?, int("y")?.try_into().ok()?),
        content_size: (size("width")?, size("height")?),
        scale: v.get("scale")?.as_f64().filter(|s| *s > 0.0)?,
        maximized: v.get("maximized").and_then(|m| m.as_bool()).unwrap_or(false),
        ..Default::default()
    })
}

impl<B: Body> Library<B> {
    /// Полка в памяти, без файлов.
    pub fn new(docs: Vec<Doc<B>>) -> Self {
        let mut lib = Self {
            docs,
            current: 0,
            more_results: 0,
            search: TextEdit::default(),
            sidebar: true,
            hidden_offers: Vec::new(),
            updates: None,
            find: Find::default(),
            title: TextEdit::default(),
            renaming: false,
            confirm_delete: None,
            menu_for: None,
            problem: None,
            notice: None,
            settings: false,
            dropping: false,
            folder: None,
            connections: Default::default(),
            google: None,
            icloud: None,
            server: None,
            protected: Default::default(),
            joining: Joining::default(),
            putting: Putting::default(),
            drive: None,
            drive_dirty: false,
            controls: Default::default(),
            asking: None,
            opening: Vec::new(),
            wanted: None,
            arrived: Vec::new(),
            closing: None,
            creating: Vec::new(),
            refreshed: false,
            placed: None,
            moved: false,
            first_change: None,
            due: None,
        };
        lib.never_empty(0);
        lib
    }

    /// Включает обновление самого приложения.
    pub fn with_updates(mut self, app: &'static str) -> Self {
        self.updates = self.folder.clone().map(|f| Updates::new(app, f.path));
        self
    }

    /// То же, но выпуски лежат на своём сервере.
    pub fn with_feed(mut self, app: &'static str, feed: Feed) -> Self {
        self.updates = self.folder.clone().map(|f| Updates::from_feed(app, f.path, feed));
        self
    }

    /// Подключает Google. Без папки на диске связь с ним не пережила бы перезапуск.
    pub fn with_google(mut self, app: &'static str) -> Self {
        self.google = self.folder.as_ref().map(|_| {
            let mut g = Google::new(app);
            g.check_copies = self.controls.enabled;
            g
        });
        self
    }

    /// Разрешает предложить отдельный вход с доступом к метаданным и к Документам и Таблицам.
    /// Сам по себе этот вызов не меняет ни режим, ни разрешения текущего входа.
    pub fn with_drive_catalog(mut self) -> Self {
        if let Some(g) = &mut self.google {
            g.allow_catalog = true;
        }
        self
    }

    /// Подключает поддельный Google на этом компьютере, для тестов.
    #[doc(hidden)]
    pub fn with_local_google(mut self, app: &'static str, port: u16) -> Self {
        let mut g = Google::local(app, port);
        g.check_copies = self.controls.enabled;
        self.google = Some(g);
        self.drive.get_or_insert_with(Drive::default);
        self
    }

    /// Открывает папку. При первом запуске, когда её ещё нет, полка начинается с `samples`.
    pub fn open(folder: PathBuf, samples: impl FnOnce() -> Vec<Doc<B>>) -> Self {
        let mut docs = Vec::new();
        let mut unreadable = 0;
        let mut problem = None;
        match fs::read_dir(&folder) {
            Ok(entries) => {
                for path in entries.flatten().map(|e| e.path()) {
                    if path.extension() != Some(OsStr::new("json")) {
                        continue;
                    }
                    let id = path.file_stem().and_then(OsStr::to_str);
                    let doc = id.and_then(|id| Doc::from_text(id, &fs::read_to_string(&path).ok()?));
                    match doc {
                        Some(d) => docs.push(d),
                        None => unreadable += 1,
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => docs = samples(),
            Err(e) => problem = Some(tr!("Can’t open library: {}", e)),
        }
        if unreadable > 0 {
            problem = Some(if unreadable == 1 { tr!("Can’t read 1 file").into() } else { tr!("Can’t read {} files", unreadable) });
        }
        let _ = fs::remove_file(folder.join(OLD_DRIVE_FILE));
        let drive = fs::read_to_string(folder.join(DRIVE_FILE)).ok().and_then(|t| Drive::from_text(&t));
        Self::from_folder(Home::plain(folder), docs, drive, problem)
    }

    /// Открывает полку с хранилищем приложения. До возврата проверяет и те подключения,
    /// которые окно включит позже. При ошибке не создаёт файлы и не переключается на обычную запись.
    pub fn open_with_storage(
        folder: PathBuf, samples: impl FnOnce() -> Vec<Doc<B>>, storage: Arc<dyn LibraryStorage>,
    ) -> io::Result<Self> {
        let folder = std::path::absolute(folder)?;
        let drive = optional(storage.as_ref(), &folder.join(DRIVE_FILE), Drive::from_text)?;
        let connections = crate::icloud::Connections::read(storage.as_ref(), &folder)?;
        let mut docs = Vec::new();
        match fs::read_dir(&folder) {
            Ok(entries) => {
                for entry in entries {
                    let path = entry?.path();
                    if path.extension() != Some(OsStr::new("json")) {
                        continue;
                    }
                    let bytes = storage.read(&path)?;
                    let id = path.file_stem().and_then(OsStr::to_str).ok_or(io::ErrorKind::InvalidData)?;
                    let text = std::str::from_utf8(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
                    docs.push(Doc::from_text(id, text).ok_or(io::ErrorKind::InvalidData)?);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => docs = samples(),
            Err(e) => return Err(e),
        }
        let home = Home { path: folder, storage: Some(storage) };
        let mut lib = Self::from_folder(home, docs, drive, None);
        lib.connections = connections;
        Ok(lib)
    }

    fn from_folder(folder: Home, mut docs: Vec<Doc<B>>, drive: Option<Drive>, problem: Option<String>) -> Self {
        docs.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
        let mut lib = Self::new(docs);
        lib.drive = drive;
        // Файл связи и кэш списка могли сохраниться по разные стороны аварийного выхода.
        if lib.catalog() {
            for doc in lib.docs.iter_mut().filter(|d| d.link.is_some() && !d.from_catalog) {
                doc.from_catalog = true;
                doc.dirty = true;
            }
        }
        let hidden = fs::read_to_string(folder.join(OFFERS_FILE)).unwrap_or_default();
        lib.hidden_offers = [Offer::Google, Offer::Icloud].into_iter().filter(|o| hidden.lines().any(|l| l == o.name())).collect();
        lib.folder = Some(folder);
        lib.problem = problem;
        lib.due = lib.docs.iter().any(|d| d.dirty).then_some(0.0);
        lib
    }

    pub(crate) fn is_offer_hidden(&self, offer: Offer) -> bool {
        self.hidden_offers.contains(&offer)
    }

    /// Убирает предложение навсегда: облако по-прежнему подключается из меню File.
    pub(crate) fn hide_offer(&mut self, offer: Offer) {
        if self.is_offer_hidden(offer) {
            return;
        }
        self.hidden_offers.push(offer);
        let Some(folder) = &self.folder else { return };
        let names: String = self.hidden_offers.iter().map(|o| format!("{}\n", o.name())).collect();
        if let Err(e) = write_state(folder, &names) {
            self.problem = Some(tr!("Can’t save: {}", e));
        }
    }

    /// Поверх документа открыто окошко: клавиши, нажатые в нём, документу не предназначены.
    pub fn has_dialog(&self) -> bool {
        !self.protected.is_empty() || self.book_error().is_some()
            || self.settings
            || self.joining.shown
            || self.putting.doc.is_some()
            || self.asking.is_some()
            || self.controls.reviewing
            || self.confirm_delete.is_some()
            || self.notice.is_some()
            || self.updates.as_ref().is_some_and(|u| u.shown)
            || self.doc().reviewing()
            || self.has_file_clash()
            || self.clash().is_some()
    }

    pub(crate) fn editing(&self) -> bool {
        self.docs.iter().any(|d| matches!(d.hold, Some(Hold::Editing { .. })))
    }

    /// `Some(id)` начинает составную правку. При `false` начинать нельзя:
    /// например, сначала нужно решить судьбу предыдущей. `None` завершает её.
    /// Обе версии и запрет отправки записываются одним переименованием файла.
    pub fn hold_back(&mut self, id: Option<String>) -> bool {
        if let Some(id) = id {
            if self.editing() { return false; }
            let Some(d) = self.docs.iter_mut().find(|d| d.id == id) else { return false };
            if d.held() {
                d.show_review(true);
                return false;
            }
            d.hold = Some(Hold::Editing { before: d.body.save(), revision: d.body.revision() });
        } else {
            self.end_turn(false);
        }
        true
    }

    /// Ответ оборвался, но команды уже могли изменить документ.
    pub fn interrupt(&mut self) {
        self.end_turn(true);
    }

    fn end_turn(&mut self, interrupted: bool) {
        let Some(i) = self.docs.iter().position(|d| matches!(d.hold, Some(Hold::Editing { .. }))) else { return };
        let d = &mut self.docs[i];
        if let Some((before, pending)) = d.checkpoint() {
            if interrupted {
                d.hold = Some(Hold::Review { before: before.clone(), pending, asking: true });
                d.dirty = true;
                self.due = Some(0.0);
            } else {
                self.commit_turn(i);
            }
        } else {
            d.hold = None;
        }
    }

    /// Отмена возвращает состояние до начала ответа, включая ещё не отправленный
    /// ввод человека. Не считаем его подтверждённым только из-за перезапуска.
    pub(crate) fn decide(&mut self, keep: bool) {
        let d = self.doc_mut();
        let Some(Hold::Review { before, pending, .. }) = &d.hold else { return };
        if !keep {
            let Some(mut body) = B::load(before).filter(|b| b.kind() == d.kind()) else {
                self.problem = Some(tr!("Can’t restore the previous version").into());
                return;
            };
            if let Some(l) = &mut d.link {
                l.base.attach(&mut body);
                l.clean = None;
                l.pulled = None;
            }
            d.seen = body.revision();
            d.body = body;
            if let Some(l) = &mut d.file {
                l.forget_put();
                l.clean = (!pending).then_some(d.seen);
            }
        }
        self.commit_turn(self.current);
    }

    fn commit_turn(&mut self, i: usize) {
        let d = &mut self.docs[i];
        let Some(folder) = &self.folder else {
            d.hold = None;
            return;
        };
        d.hold = Some(Hold::Committing);
        if let Err(e) = d.store(folder) {
            d.dirty = true;
            self.problem = Some(tr!("Can’t save: {}", e));
            self.due = Some(0.0);
        }
    }

    /// Папка с документами. `None` у полки в памяти.
    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// Окно закрывают: последние правки уже уходят.
    pub fn is_closing(&self) -> bool {
        self.closing.is_some()
    }

    pub fn doc(&self) -> &Doc<B> {
        &self.docs[self.current]
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        self.docs.iter().position(|d| d.id == id)
    }

    pub fn doc_mut(&mut self) -> &mut Doc<B> {
        &mut self.docs[self.current]
    }

    pub(crate) fn file(&self, id: &str) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(format!("{id}.json")))
    }

    /// Свободное имя файла. Проверяем и диск: там может лежать файл, который не прочитался.
    fn free_id(&self, now: i64) -> String {
        (0..)
            .map(|n| format!("{}", now + n))
            .find(|id| self.docs.iter().all(|d| d.id != *id) && !self.file(id).is_some_and(|p| p.exists()))
            .unwrap_or_default()
    }

    fn never_empty(&mut self, now: i64) {
        if self.docs.is_empty() {
            let mut doc = Doc::new(self.free_id(now), tr!("Untitled"), now, B::default());
            // Пустая замена не стоит файла, пока в ней ничего не написали.
            doc.dirty = false;
            self.docs.push(doc);
        }
    }

    /// Новый пустой документ вида `kind` в начале списка. Становится текущим.
    pub fn add(&mut self, kind: usize, now: i64) {
        let title = (1..)
            .map(|n| if n == 1 { tr!("Untitled").to_owned() } else { format!("{} {n}", tr!("Untitled")) })
            .find(|t| self.docs.iter().all(|d| d.title != *t))
            .unwrap_or_default();
        self.insert(title, B::blank(kind), now);
    }

    /// Кладёт документ в начало списка и делает текущим.
    pub(crate) fn insert(&mut self, title: String, body: B, now: i64) {
        let doc = Doc::new(self.free_id(now), title, now, body);
        self.docs.insert(0, doc);
        self.current = 0;
        self.search.clear();
        self.due = Some(0.0);
    }

    /// Открывает файлы из других программ как новые документы. `true`, если открылся хоть один.
    pub fn import(&mut self, paths: &[PathBuf], now: i64) -> bool {
        let mut opened = false;
        let mut failed = Vec::new();
        let mut notes = Losses::default();
        for path in paths {
            let file = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            let stem = path.file_stem().unwrap_or(path.as_os_str()).to_string_lossy();
            let ext = extension(&file);
            let bytes = if ext == "numbers" && B::kind_of(&ext).is_some() {
                match crate::icloud::read_disk(path) {
                    Ok((stamp, bytes)) if crate::numbers_lock::protected(&bytes) => {
                        let Some(parent) = std::path::absolute(path).ok().and_then(|p| p.parent().map(Path::to_path_buf))
                            .filter(|_| path.file_name().and_then(|n| n.to_str()).is_some()) else {
                            failed.push(file.into_owned());
                            continue;
                        };
                        let source = crate::icloud::locked::Source { path: file.into_owned(), local: Some(parent), stamp, account: None };
                        self.protected.push_back(crate::numbers_lock::Prompt::new(stem.into_owned(), bytes, source));
                        continue;
                    }
                    other => other.map(|(_,bytes)| bytes),
                }
            } else { crate::icloud::import_bytes(path) }.map_err(|e| e.to_string());
            let docs = match bytes.and_then(|b| B::import_file(&ext, b)) {
                Ok(docs) => docs,
                Err(e) => {
                    failed.push(format!("{file}: {e}"));
                    continue;
                }
            };
            opened = true;
            // С конца: тогда первый лист книги окажется первым в списке и открытым.
            for d in docs.into_iter().rev() {
                let title = d.name.as_ref().map_or_else(|| stem.to_string(), |n| format!("{stem} – {n}"));
                notes.join(d.notes);
                self.insert(title, d.body, now);
            }
        }
        let title = match (failed.len(), opened) {
            (0, _) => tr!("Some things didn’t carry over"),
            (1, _) => tr!("Can’t open the file"),
            _ => tr!("Can’t open some files"),
        };
        failed.append(&mut notes.into_notes());
        if !failed.is_empty() {
            self.notice = Some(Notice { title: title.into(), lines: failed });
        }
        opened
    }

    /// Убирает документ из списка. `true`, если он был открыт и окну нужен другой.
    pub fn remove(&mut self, id: &str, now: i64) -> bool {
        let Some(i) = self.position(id) else { return false };
        if self.docs[i].pending_book() { return false; }
        self.docs.remove(i);
        self.never_empty(now);
        let was_open = i == self.current;
        if i < self.current || self.current == self.docs.len() {
            self.current -= 1;
        }
        was_open
    }

    /// Записывает название из поля. Без начатого переименования ничего не делает.
    pub fn rename(&mut self, now: i64) {
        if !std::mem::take(&mut self.renaming) || !self.can_rename_google(self.current) {
            return;
        }
        let title = self.title.text.trim().to_owned();
        let doc = self.doc_mut();
        if !title.is_empty() && title != doc.title {
            doc.title = title;
            if let Some(l) = &mut doc.link {
                l.next = 0.0;
            }
            doc.modified = now;
            doc.dirty = true;
            self.due = Some(0.0);
        }
    }

    /// Номера документов, подходящих под строку поиска.
    pub fn found(&self) -> Vec<usize> {
        let q = self.search.text.trim().to_lowercase();
        let hit = |d: &Doc<B>| d.title.to_lowercase().contains(&q) || d.contains(&q);
        (0..self.docs.len()).filter(|i| q.is_empty() || hit(&self.docs[*i])).collect()
    }

    /// Убирает документ, чьё содержимое целиком есть в другом. В Корзину он поэтому не идёт.
    pub(crate) fn discard(&mut self, id: &str, now: i64) {
        if let Some(file) = self.leaving(id, true) {
            let _ = std::fs::remove_file(file);
        }
        self.refreshed |= self.remove(id, now);
    }

    /// Помечает путь на удаление и отдаёт его, если файл уже есть на диске.
    pub(crate) fn leaving(&mut self, id: &str, on: bool) -> Option<PathBuf> {
        let path = self.file(id).filter(|p| p.exists());
        if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
            d.leaving = on && path.is_some();
        }
        path
    }

    /// Запоминает, где стоит окно. Полный экран и свёрнутое окно не считаются:
    /// иначе следующий запуск открыл бы окно во весь экран, но без самого режима.
    pub(crate) fn place(&mut self, p: WindowPlacement) {
        if !p.full_screen && !p.minimized && p.content_size.0 > 0 && p.content_size.1 > 0 {
            self.placed = Some(p);
            self.moved = true;
        }
    }

    /// Замечает правки и сохраняет их, когда работа приостановилась. `t` это время окна в секундах.
    pub fn tick(&mut self, t: f64, tx: &mut Tx) -> bool {
        let now = tx.unix_ms();
        let mended = self.docs.get_mut(self.current).is_some_and(|d| d.body.mend());
        let changed = self.notice(t, now) | mended;
        let saved = self.due.is_some_and(|due| t >= due) && self.flush(t);
        let synced = self.sync(t, tx) | self.watch(t, tx);
        if let Some(due) = self.due {
            tx.wake_after_key(SAVE, Duration::from_secs_f64((due - t).max(0.0) + 0.001));
        }
        changed || synced || saved
    }

    pub(crate) fn notice(&mut self, t: f64, now: i64) -> bool {
        let mut changed = false;
        for d in &mut self.docs {
            let revision = d.body.revision();
            if revision != d.seen {
                d.seen = revision;
                d.modified = now;
                d.dirty = true;
                changed = true;
                // При первом изменении файла без права записи оставляем отдельную копию.
                // Даже если права потом вернутся, эти правки не уйдут в оригинал сами.
                if d.link.as_ref().is_some_and(|l| self.drive.as_ref().is_some_and(|drive| drive.read_only(&l.file))) {
                    d.from_google = true;
                    d.link = None;
                    self.notice = Some(Notice {
                        title: tr!("Editing a local copy").into(),
                        lines: vec![tr!("You can only view this file in Google. Your changes stay on this computer.").into()],
                    });
                }
                if let Some(l) = &mut d.link {
                    l.first_edit.get_or_insert(t);
                    l.last_edit = t;
                    l.active = t;
                }
                if let Some(s) = &mut d.locked { s.edited(t); }
                if let Some(l) = &mut d.file {
                    l.edited(t);
                }
            }
        }
        if std::mem::take(&mut self.moved) || changed {
            let first = *self.first_change.get_or_insert(t);
            self.due = Some((t + IDLE).min(first + LONGEST));
        }
        changed
    }

    /// Пишет все изменённые документы. `true`, если сообщение о проблеме поменялось.
    fn flush(&mut self, t: f64) -> bool {
        self.first_change = None;
        self.due = None;
        let Some(folder) = &self.folder else { return false };
        let mut failed = None;
        for d in self.docs.iter_mut().filter(|d| d.dirty && !d.leaving) {
            if let Err(e) = d.store(folder) {
                failed = Some(e);
            }
        }
        // Папку здесь не создаём: по её отсутствию полка узнаёт первый запуск.
        if let Some(p) = self.placed.take()
            && fs::write(folder.join(WINDOW_FILE), placement_text(&p)).is_err()
        {
            self.placed = Some(p);
        }
        if std::mem::take(&mut self.drive_dirty) {
            let path = folder.join(DRIVE_FILE);
            // Теперь здесь ещё и режим разрешений: прерывание записи не должно обнулить его.
            let result = match &self.drive {
                Some(d) if self.controls.enabled => folder.write(DRIVE_FILE, &d.connection_only().to_text()),
                Some(d) => folder.write(DRIVE_FILE, &d.to_text()),
                None => match fs::remove_file(path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    other => other,
                },
            };
            let result = result.and_then(|()| {
                if self.controls.enabled {
                    for old in [OLD_DRIVE_FILE, ".drive.state.tmp", ".google.state.tmp"] {
                        crate::privacy::remove(&folder.join(old))?;
                    }
                }
                Ok(())
            });
            if let Err(e) = result {
                self.drive_dirty = true;
                failed = Some(e);
            }
        }
        for c in [&mut self.icloud, &mut self.server].into_iter().flatten() {
            if let Err(e) = c.keep() {
                failed = Some(e);
            }
        }
        let failure = tr!("Can’t save");
        let ours = self.problem.as_ref().is_some_and(|p| p.starts_with(failure));
        let next = match failed {
            Some(e) => {
                self.due = Some(t + RETRY);
                Some(format!("{failure}: {e}"))
            }
            None if ours => None,
            None => return false,
        };
        let changed = next != self.problem;
        self.problem = next;
        changed
    }

    pub(crate) fn unsaved(&self) -> bool {
        self.folder.is_some() && (self.controls.enabled && self.drive_dirty || self.docs.iter().any(|d| d.dirty && !d.leaving))
    }

    /// Последнее сохранение перед выходом, без ожидания паузы.
    pub fn save_now(&mut self, now: i64) {
        self.notice(0.0, now);
        self.flush(0.0);
    }
}

fn placement_text(p: &WindowPlacement) -> String {
    // В Windows рамка развёрнутого окна выходит за край экрана. Для «Восстановить»
    // нужны границы обычного окна, а разворачивать его при запуске должна сама ОС.
    let ((x, y), (width, height)) = p.restore.unwrap_or((p.position, p.content_size));
    json!({
        "x": x,
        "y": y,
        "width": width,
        "height": height,
        "scale": p.scale,
        "maximized": p.maximized,
    })
    .to_string()
}

fn write_state(folder: &Path, names: &str) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    fs::write(folder.join(OFFERS_FILE), names)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[derive(Default)]
    pub(crate) struct Note(pub String);

    impl Body for Note {
        type Cloud = crate::sync::tests::Sky;

        fn revision(&self) -> u64 {
            self.0.len() as u64
        }
        fn prepare_save(&self) -> io::Result<()> {
            if self.0 == "missing sidecar" { Err(io::ErrorKind::StorageFull.into()) } else { Ok(()) }
        }
        fn save(&self) -> Value {
            assert_ne!(self.0, "missing sidecar");
            self.0.clone().into()
        }
        fn load(v: &Value) -> Option<Self> {
            Some(Self(v.as_str()?.to_owned()))
        }
        fn preview(&self) -> String {
            self.0.clone()
        }
        fn contains(&self, lower: &str) -> bool {
            self.0.contains(lower)
        }
        const EXT: &'static str = "txt";
        const FORMAT: &'static str = "Text";
        const COPIES: &'static [(&'static str, &'static str)] = &[("log", "Log")];
        fn import_copy(_: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
            Self::import([b"log: ", &bytes[..]].concat())
        }
        fn import(bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
            let text = String::from_utf8(bytes).map_err(|_| "not text")?;
            let many = text.contains('|');
            let doc = |s: &str| Imported {
                name: many.then(|| s.to_uppercase()),
                place: s.chars().take(1).collect(),
                body: Self(s.into()),
                notes: {
                    let mut l = Losses::default();
                    l.add("sign was lost.", "signs were lost.", s.matches('!').count());
                    l
                },
            };
            Ok(text.split('|').map(doc).collect())
        }
        fn export(&self, _: &str) -> Result<Vec<u8>, String> {
            Ok(self.0.clone().into_bytes())
        }
        /// Часть после `#` приложение будто бы не понимает, а `?` вставить не может.
        fn update(&self, original: Vec<u8>, place: &str) -> Result<Vec<u8>, String> {
            if self.0.contains('?') {
                return Err("No questions.".into());
            }
            let text = String::from_utf8(original).unwrap();
            let part = |p: &str| if p.starts_with(place) { self.0.clone() } else { p.to_owned() };
            Ok(text.split('|').map(part).collect::<Vec<_>>().join("|").into_bytes())
        }
        fn is_same(&self, other: &Self) -> bool {
            self.0 == other.0
        }
        fn is_outdated(&self) -> bool {
            self.0 == "old"
        }
    }

    pub(crate) struct Temp(pub PathBuf);

    impl Temp {
        pub(crate) fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("shelf-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            Self(p)
        }

        pub(crate) fn open(&self) -> Library<Note> {
            Library::open(self.0.clone(), || vec![Doc::new("a", "First", 5, Note("one".into()))])
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<_> =
                fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn imported_files_become_documents_and_failures_are_explained() {
        let dir = Temp::new("import");
        let mut lib = dir.open();
        lib.save_now(5);
        let file = |name: &str, bytes: &[u8]| {
            let p = dir.0.join(name);
            fs::write(&p, bytes).unwrap();
            p
        };
        let (book, one, bad) = (file("Book.txt", b"a|b!"), file("One.txt", b"c"), file("Bad.txt", &[0xFF]));
        assert!(lib.import(std::slice::from_ref(&one), 7) && lib.notice.is_none());
        assert!(lib.import(&[book, bad.clone()], 9));
        let titles: Vec<_> = lib.docs.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, ["Book – A", "Book – B!", "One", "First"]);
        assert_eq!((lib.current, lib.doc().0.as_str()), (0, "a"));
        let n = lib.notice.take().unwrap();
        assert_eq!(n.title, "Can’t open the file");
        assert_eq!(n.lines, ["Bad.txt: not text", "1 sign was lost."]);
        assert!(!lib.import(&[bad, dir.0.join("none.txt")], 9));
        lib.save_now(10);
        assert_eq!(dir.open().docs.len(), 4, "открытое из файла сохраняется на полке");
    }

    #[test]
    fn edits_survive_a_restart_and_samples_do_not_come_back() {
        let dir = Temp::new("restart");
        let mut lib = dir.open();
        assert_eq!(lib.due, Some(0.0), "примеры записываются сразу: иначе часть их пропала бы");
        lib.add(0, 10);
        lib.doc_mut().0.push_str("two “quoted”\n");
        lib.title.replace_text("  Renamed ");
        lib.renaming = true;
        lib.rename(20);
        lib.save_now(30);
        assert_eq!(dir.files(), ["10.json", "a.json"]);
        let lib = dir.open();
        let shown: Vec<_> = lib.docs.iter().map(|d| (d.title.as_str(), d.0.as_str(), d.modified)).collect();
        assert_eq!(shown, [("Renamed", "two “quoted”\n", 30), ("First", "one", 5)]);
        assert!(lib.due.is_none(), "прочитанное без правок не переписывается");
        fs::remove_file(dir.0.join("a.json")).unwrap();
        fs::remove_file(dir.0.join("10.json")).unwrap();
        let mut lib = dir.open();
        assert_eq!((lib.docs.len(), lib.doc().title.as_str()), (1, "Untitled"));
        lib.save_now(40);
        assert!(dir.files().is_empty(), "пустая замена не создаёт файл");
    }

    #[test]
    fn damaged_and_newer_files_are_reported_and_left_alone() {
        let dir = Temp::new("damaged");
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(dir.0.join("7.json"), "{\"version\":1,").unwrap();
        let newer = "{\"version\":2,\"title\":\"x\",\"modified\":1,\"body\":\"y\"}";
        fs::write(dir.0.join("8.json"), newer).unwrap();
        let mut lib = dir.open();
        assert_eq!(lib.problem.as_deref(), Some("Can’t read 2 files"));
        lib.add(0, 7);
        assert_eq!(lib.doc().id, "9", "имя нечитаемого файла занято");
        lib.save_now(9);
        assert_eq!(fs::read_to_string(dir.0.join("8.json")).unwrap(), newer);
        assert!(lib.problem.is_some(), "удачная запись не прячет чужую проблему");
    }

    #[test]
    fn the_window_comes_back_where_it_was_left() {
        let dir = Temp::new("window");
        let mut lib = dir.open();
        assert_eq!(last_placement(&dir.0), None);
        let left = WindowPlacement { position: (-300, 40), content_size: (1600, 1200), scale: 2.0, ..Default::default() };
        lib.place(left);
        lib.place(WindowPlacement { position: (0, 0), content_size: (3024, 1964), full_screen: true, ..left });
        lib.place(WindowPlacement { minimized: true, ..left });
        lib.save_now(5);
        assert_eq!(last_placement(&dir.0), Some(left));
        let lib = dir.open();
        assert_eq!((lib.docs.len(), lib.problem), (1, None), "файл окна это не документ");
        for bad in ["", "{}", r#"{"x":1,"y":1,"width":0,"height":5,"scale":2}"#, r#"{"x":1,"y":1,"width":5,"height":5,"scale":0}"#] {
            fs::write(dir.0.join(WINDOW_FILE), bad).unwrap();
            assert_eq!(last_placement(&dir.0), None, "{bad}");
        }
    }

    #[test]
    fn a_maximized_window_keeps_its_normal_frame() {
        let dir = Temp::new("maximized");
        fs::create_dir_all(&dir.0).unwrap();
        let mut lib = dir.open();
        let normal = WindowPlacement { position: (40, 50), content_size: (900, 600), scale: 1.0, ..Default::default() };
        fs::write(dir.0.join(WINDOW_FILE), r#"{"x":40,"y":50,"width":900,"height":600,"scale":1}"#).unwrap();
        assert_eq!(last_placement(&dir.0), Some(normal), "старая запись без признака разворота");
        lib.place(WindowPlacement {
            position: (-8, -8),
            content_size: (1024, 720),
            maximized: true,
            restore: Some((normal.position, normal.content_size)),
            ..normal
        });
        lib.place(WindowPlacement { minimized: true, ..normal });
        lib.save_now(5);
        assert_eq!(last_placement(&dir.0), Some(WindowPlacement { maximized: true, ..normal }));
        lib.place(normal);
        lib.save_now(6);
        assert_eq!(last_placement(&dir.0), Some(normal));
    }

    #[test]
    fn moving_the_window_is_saved_after_a_pause() {
        let dir = Temp::new("moving");
        let mut lib = dir.open();
        lib.save_now(5);
        lib.place(WindowPlacement { content_size: (900, 600), scale: 1.0, ..Default::default() });
        assert!(!lib.notice(2.0, 9), "перерисовывать нечего");
        assert_eq!(lib.due, Some(2.0 + IDLE));
        lib.flush(3.0);
        assert_eq!(last_placement(&dir.0).map(|p| p.content_size), Some((900, 600)));
        assert_eq!(lib.doc().modified, 5);
    }

    #[test]
    fn a_failed_save_is_shown_and_retried() {
        let dir = Temp::new("failed");
        // На месте папки лежит файл, поэтому создать её нельзя.
        fs::write(&dir.0, "").unwrap();
        let mut lib = Library::new(vec![Doc::new("a", "First", 5, Note("one".into()))]);
        lib.folder = Some(Home::plain(dir.0.clone()));
        assert!(lib.flush(1.0));
        assert!(lib.problem.as_ref().unwrap().starts_with("Can’t save"));
        assert_eq!(lib.due, Some(1.0 + RETRY));
        fs::remove_file(&dir.0).unwrap();
        assert!(lib.flush(6.0));
        assert_eq!((lib.problem.as_deref(), dir.files()), (None, vec!["a.json".to_owned()]));
    }

    #[test]
    fn continuous_typing_has_a_durable_checkpoint_after_two_seconds() {
        let dir = Temp::new("continuous-input");
        let mut lib = dir.open();
        lib.save_now(1);
        for i in 0..=25 {
            let t = f64::from(i) / 10.0;
            lib.doc_mut().0.push('x');
            lib.notice(t, 2);
            if lib.due.is_some_and(|due| due <= t) {
                lib.flush(t);
            }
        }
        let restored = dir.open();
        assert!(restored.doc().0.len() >= 3 + 20);
        assert_ne!(restored.doc().0, lib.doc().0, "ввод не пишется на каждый символ");
    }

    #[test]
    fn saving_waits_for_a_pause_but_not_forever() {
        let mut lib = Library::new(vec![Doc::new("a", "First", 5, Note::default())]);
        for i in 0..40 {
            lib.doc_mut().0.push('x');
            lib.notice(f64::from(i) * 0.5, 9);
        }
        assert_eq!(lib.due, Some(LONGEST));
        lib.flush(LONGEST);
        lib.doc_mut().0.push('x');
        lib.notice(30.0, 9);
        assert_eq!(lib.due, Some(30.0 + IDLE));
    }

    #[test]
    fn removing_keeps_the_open_document_open() {
        let doc = |id: &str| Doc::new(id, id, 0, Note::default());
        let mut lib = Library::new(vec![doc("a"), doc("b"), doc("c")]);
        lib.current = 2;
        assert!(!lib.remove("a", 0));
        assert_eq!(lib.doc().id, "c");
        assert!(lib.remove("c", 0));
        assert_eq!(lib.doc().id, "b");
        assert!(lib.remove("b", 0));
        assert_eq!(lib.doc().title, "Untitled");
    }
}
