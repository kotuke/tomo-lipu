//! Язык интерфейса. Английские строки стоят прямо в коде, а русские лежат в словаре `russian`
//! и подставляются в момент показа, поэтому язык меняется на ходу.
//!
//! В документах и файлах всё остаётся независимым от языка: от него зависит только то, что видно.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Display;
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::Label;

#[path = "lang/russian.rs"]
mod russian;

/// Строки приложения, которых нет в общем словаре.
static EXTRA: OnceLock<&'static [(&'static str, &'static str)]> = OnceLock::new();

static RUSSIAN: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Язык одного теста: остальные идут рядом в соседних потоках.
    static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
}

pub fn is_russian() -> bool {
    FORCED.get().unwrap_or_else(|| RUSSIAN.load(Ordering::Relaxed))
}

/// Выполняет `f` на русском. Для тестов.
#[doc(hidden)]
pub fn in_russian<T>(f: impl FnOnce() -> T) -> T {
    let was = FORCED.replace(Some(true));
    let out = f();
    FORCED.set(was);
    out
}

/// Первый из знакомых языков в настройках macOS. Туда же попадает язык, выбранный для одного приложения.
fn preferred(tags: &[String]) -> bool {
    let known = |t: &str| match t.split(['-', '_']).next()? {
        "ru" => Some(true),
        "en" => Some(false),
        _ => None,
    };
    tags.iter().find_map(|t| known(t)).unwrap_or(false)
}

/// Язык, выбранный в самом приложении. В macOS его помнит система.
const LANGUAGE_FILE: &str = "language.state";

/// Узнаёт язык при запуске. `SHELF_LANG` подменяет его для снимков и проверок. `extra` это строки
/// приложения, которых нет в общем словаре: английская и русская.
pub fn init(app: &str, extra: &'static [(&'static str, &'static str)]) {
    let _ = EXTRA.set(extra);
    let chosen = std::env::var("SHELF_LANG").ok();
    let chosen = chosen.or_else(|| std::fs::read_to_string(crate::library_folder(app)?.join(LANGUAGE_FILE)).ok());
    let tags = chosen.map_or_else(rune::system_languages, |l| vec![l]);
    speak(preferred(&tags));
}

fn speak(russian: bool) {
    RUSSIAN.store(russian, Ordering::Relaxed);
    rune::set_labels(|l| is_russian().then(|| rune_label(l)).flatten());
}

/// Меняет язык и запоминает его там же, где это делают Системные настройки: в разделе «Язык и регион»
/// у каждой программы может быть свой язык, и окна самой macOS берут его оттуда же.
pub(crate) fn switch(bundle: &str, app: &str) {
    let russian = !is_russian();
    speak(russian);
    if !cfg!(target_os = "macos") {
        // Не вышло запомнить: язык вернётся к системному после перезапуска.
        if let Some(folder) = crate::library_folder(app) {
            // До первого сохранения папки ещё нет.
            let _ = std::fs::create_dir_all(&folder);
            let _ = std::fs::write(folder.join(LANGUAGE_FILE), if russian { "ru" } else { "en" });
        }
        return;
    }
    let order = if russian { ["ru", "en"] } else { ["en", "ru"] };
    let _ = Command::new("/usr/bin/defaults")
        .args(["write", bundle, "AppleLanguages", "-array"])
        .args(order)
        .status();
}

/// Русский перевод строки, если он есть.
pub fn find(en: &str) -> Option<&'static str> {
    static WORDS: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    WORDS.get_or_init(|| russian::WORDS.iter().chain(EXTRA.get().copied().unwrap_or_default()).copied().collect()).get(en).copied()
}

/// Строки, где названо то, чего в Windows нет.
const WINDOWS: &[(&str, &str, &str)] = &[
    ("On This Mac", "On This Computer", "На этом компьютере"),
    ("Files on this Mac", "Files on this computer", "Файлы на этом компьютере"),
    ("Show in Finder", "Show in Explorer", "Показать в Проводнике"),
    ("Can’t show the file in Finder", "Can’t show the file in Explorer", "Не удалось показать файл в Проводнике"),
    ("Your version is safe on this Mac.", "Your version is safe on this computer.", "Ваша версия цела на этом компьютере."),
    (
        "Only the copy on this Mac is removed, together with any changes that haven’t reached Google. The file in Google stays.",
        "Only the copy on this computer is removed, including changes that haven’t reached Google. The file in Google stays.",
        "Удалится только копия на этом компьютере вместе с правками, которые ещё не ушли в Google. Файл в Google останется.",
    ),
    (
        "Edits stay in this copy on your Mac. The {} file in {} doesn’t change.",
        "Edits stay in this copy on your computer. The {} file in {} doesn’t change.",
        "Правки останутся в копии на этом компьютере. Файл {} в {} не изменится.",
    ),
    (
        "Copies of these files stay on this Mac so you can work offline. They are sent only to Google.",
        "Copies of these files stay on this computer so you can work offline. They are sent only to Google.",
        "Копии этих файлов остаются на компьютере для работы без интернета. Они отправляются только в Google.",
    ),
    (
        "If it’s still in your Drive, choose it in the browser window that opens. The copy on this Mac stays either way.",
        "If the file is still in your Drive, choose it in the browser. The copy on this computer stays either way.",
        "Если файл ещё на Диске, выберите его в браузере. Копия на этом компьютере останется в любом случае.",
    ),
    (
        "Keep working: changes are saved on this Mac and go to Google when the connection is back.",
        "Keep working: changes are saved on this computer and go to Google when the connection is back.",
        "Продолжайте работать: правки сохраняются на компьютере и уйдут в Google, когда появится интернет.",
    ),
    (
        "Can’t save the sign-in to the Keychain: {}",
        "Can’t save the sign-in in Credential Manager: {}",
        "Не удалось сохранить данные для входа в диспетчере учётных данных: {}",
    ),
    (
        "Can’t save the password to the Keychain: {}",
        "Can’t save the password in Credential Manager: {}",
        "Не удалось сохранить пароль в диспетчере учётных данных: {}",
    ),
    (
        "iCloud Drive is turned off on this Mac. Turn it on in System Settings, Apple Account, iCloud.",
        "iCloud Drive is turned off. Turn it on in iCloud for Windows.",
        "iCloud Drive выключен. Включите его в программе iCloud для Windows.",
    ),
];

/// Строка на языке интерфейса.
pub fn t(en: &'static str) -> &'static str {
    if cfg!(windows)
        && let Some((_, en, ru)) = WINDOWS.iter().find(|(mac, ..)| *mac == en)
    {
        return if is_russian() { ru } else { en };
    }
    if !is_russian() {
        return en;
    }
    let ru = find(en);
    debug_assert!(ru.is_some(), "нет перевода: {en}");
    ru.unwrap_or(en)
}

/// Подставляет значения вместо `{}` по порядку или вместо `{0}`, `{1}` по номеру: в переводе порядок
/// бывает другим, а часть значений не нужна.
pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    let mut next = 0;
    while let Some(at) = rest.find('{') {
        let Some(len) = rest[at..].find('}') else { break };
        out += &rest[..at];
        let i = rest[at + 1..at + len].parse().unwrap_or(next);
        next += 1;
        if let Some(a) = args.get(i) {
            out += &a.to_string();
        }
        rest = &rest[at + len + 1..];
    }
    out + rest
}

/// Строка для пользователя на языке интерфейса: `tr!("Undo")` или `tr!("Can’t save: {}", e)`.
#[macro_export]
macro_rules! tr {
    ($en:literal) => { $crate::lang::t($en) };
    ($en:literal, $($arg:expr),+ $(,)?) => { $crate::lang::fill($crate::lang::t($en), &[$(&$arg),+]) };
}

/// Слова самого Rune: строка меню и меню текстовых полей. Названия как в русской macOS.
fn rune_label(l: Label) -> Option<String> {
    let s = match l {
        Label::Cut => "Вырезать",
        Label::Copy => "Скопировать",
        Label::Paste => "Вставить",
        Label::SelectAll => "Выбрать все",
        Label::Undo => "Отменить",
        Label::Redo => "Повторить",
        Label::LearnSpelling => "Запомнить слово",
        Label::NoGuesses => "Вариантов нет",
        Label::Spellcheck => "Проверять правописание",
        Label::SpellcheckLanguages => "Языки проверки",
        Label::Menu("File") => "Файл",
        Label::Menu("Edit") => "Правка",
        Label::Menu("View") => "Вид",
        Label::Menu("Window") => "Окно",
        Label::Minimize => "Свернуть",
        Label::Zoom => "Изменить масштаб",
        Label::Close => "Закрыть",
        Label::BringAllToFront => "Все окна — на передний план",
        Label::StartDictation => "Включить диктовку…",
        Label::EmojiAndSymbols => "Эмодзи и символы",
        Label::SpellingAndGrammar => "Правописание и грамматика",
        Label::CheckSpellingWhileTyping => "Проверять правописание при вводе",
        Label::Substitutions => "Замены",
        Label::SmartQuotes => "Смарт-кавычки",
        Label::SmartDashes => "Смарт-тире",
        Label::TextReplacement => "Замена текста",
        Label::About(app) => return Some(format!("О приложении {}", find(app).unwrap_or(app))),
        Label::Services => "Службы",
        Label::Hide(app) => return Some(format!("Скрыть {}", find(app).unwrap_or(app))),
        Label::HideOthers => "Скрыть остальные",
        Label::ShowAll => "Показать все",
        Label::Quit(app) => return Some(format!("Завершить {}", find(app).unwrap_or(app))),
        Label::OpenLink => "Открыть ссылку",
        Label::CopyLink => "Скопировать ссылку",
        Label::SaveImageAs => "Сохранить изображение как…",
        Label::CopyImage => "Скопировать изображение",
        Label::CopyImageAddress => "Скопировать адрес изображения",
        Label::Clear => "Очистить",
        Label::ContextMenu => "Контекстное меню",
        Label::Cancel => "Отменить",
        _ => return None,
    };
    Some(s.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_known_language_wins() {
        let pick = |tags: &[&str]| preferred(&tags.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>());
        assert!(pick(&["ru-RU", "en-US"]) && pick(&["de-DE", "ru"]));
        assert!(!pick(&["en-US", "ru-RU"]) && !pick(&["de-DE"]) && !pick(&[]));
    }

    #[test]
    fn windows_has_its_own_names_in_both_languages() {
        let mac_only = |s: &str| ["Mac", "Keychain", "Finder", "Связке ключей"].iter().any(|term| s.contains(term));
        for &(key, ru) in russian::WORDS {
            if mac_only(key) || mac_only(ru) {
                let (_, win, translated) = WINDOWS.iter().find(|(original, ..)| *original == key).expect(key);
                for line in [win, translated] {
                    assert!(!mac_only(line), "{line}");
                    assert_eq!(key.matches('{').count(), line.matches('{').count(), "{line}");
                }
            }
        }
    }

    #[test]
    fn values_land_where_the_translation_wants_them() {
        assert_eq!(fill("a {} b {} c", &[&1, &"x"]), "a 1 b x c");
        assert_eq!(fill("{1} и снова {1}, {0}", &[&1, &"x"]), "x и снова x, 1");
        assert_eq!(fill("без значений", &[&1]), "без значений");
        assert_eq!(in_russian(|| tr!("Cancel")), "Отменить");
        assert_eq!(tr!("Cancel"), "Cancel");
    }

    /// Каждая строка из кода есть в словаре, и лишних в нём нет.
    #[test]
    fn everything_is_translated() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut code = String::new();
        let mut folders: Vec<_> = ["shelf", "leko", "nimi", "pona"].map(|c| root.join(c).join("src")).into();
        while let Some(folder) = folders.pop() {
            for e in std::fs::read_dir(folder).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    folders.push(p);
                } else if !p.ends_with("lang.rs") && !p.ends_with("russian.rs") {
                    code += &std::fs::read_to_string(p).unwrap();
                }
            }
        }
        let mut missing = Vec::new();
        for call in ["tr!(", "lost.add(", "left.add("] {
            for (i, _) in code.match_indices(call) {
                let Some(rest) = code[i + call.len()..].trim_start().strip_prefix('"') else { continue };
                let text = &rest[..rest.find('"').unwrap()];
                if find(text).is_none() {
                    missing.push(text);
                }
            }
        }
        assert!(missing.is_empty(), "нет перевода: {missing:#?}");
        let unused: Vec<_> = russian::WORDS.iter().map(|(en, _)| *en).filter(|en| !code.contains(&format!("\"{en}\""))).collect();
        assert!(unused.is_empty(), "переводы ни к чему: {unused:#?}");
        let holes = |s: &str| s.matches('{').count();
        for (en, ru) in russian::WORDS {
            assert!(holes(ru) <= holes(en) || ru.contains("{0}"), "{ru}");
        }
    }
}
