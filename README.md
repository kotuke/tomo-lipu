<div align="center">

<img src="docs/images/icon-nimi.png" alt="Иконка Nimi" width="96" height="96">&nbsp;&nbsp;
<img src="docs/images/icon-leko.png" alt="Иконка Leko" width="96" height="96">&nbsp;&nbsp;
<img src="docs/images/icon-pona.png" alt="Иконка Pona" width="96" height="96">

# Tomo Lipu

**Документы, таблицы и заметки для Mac.**<br>
Три небольших приложения на Rust: Nimi открывает `.docx`, Leko — `.xlsx`, Pona — Markdown.

[![Последний выпуск](https://img.shields.io/github/v/release/kotuke/tomo-lipu?label=release&color=4b6bfb)](https://github.com/kotuke/tomo-lipu/releases/latest)
![macOS 13 и новее, Apple silicon](https://img.shields.io/badge/macOS%2013%2B-Apple%20silicon-black?logo=apple)
![Написано на Rust](https://img.shields.io/badge/Rust-2024-b7410e?logo=rust)
![Подписано Developer ID и заверено Apple](https://img.shields.io/badge/Developer%20ID-signed%20%26%20notarized-1f6feb?logo=apple)
[![Лицензия MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.png">
  <img src="docs/images/hero-light.png" alt="Окна трёх приложений: таблица семейного бюджета в Leko, документ в Nimi и заметка в Pona">
</picture>

[Скачать](https://github.com/kotuke/tomo-lipu/releases/latest) · [Вопросы и ошибки](https://github.com/kotuke/tomo-lipu/issues)

</div>

Приложения не зависят друг от друга: поставьте одно или все три. Они написаны на Rust
и [Rune](https://github.com/anomalyco/rune), а интерфейс у них на английском.

- **Правки сохраняются сами.** Документы лежат в боковой панели, там же работает поиск.
- **Файлы iCloud на своих местах.** Подключите iCloud, и папки появятся в боковой панели. Правки попадают
  в тот же файл, а его исходная версия остаётся в `~/Library/Application Support/<приложение>/Originals`.
- **Чужое оформление не теряется.** В файлах Word и Excel из iCloud меняется только то, что вы исправили.
  Если правка задела бы скрытую картинку или сноску, приложение откажется её сохранять и объяснит почему.
- **Pages и Numbers.** Такие файлы открываются копией, для этого нужны сами Pages и Numbers.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/features-dark.png">
  <img src="docs/images/features-light.png" alt="Папки iCloud в боковой панели Nimi, меню форматов в Leko, знаки Markdown у курсора и таблица в режиме чтения Pona">
</picture>

## <img src="docs/images/icon-nimi.png" alt="" width="32" height="32" align="top"> Nimi

Документы. Заголовки, списки, цитаты, ссылки, начертания и цвет текста. Внизу видно число слов и время чтения.
Открывает и сохраняет `.docx`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/nimi-dark.png">
  <img src="docs/images/nimi-light.png" alt="Nimi: документ с заголовками и списками, в боковой панели раскрыта папка iCloud">
</picture>

## <img src="docs/images/icon-leko.png" alt="" width="32" height="32" align="top"> Leko

Таблицы до 1000 строк и 26 столбцов. Формулы с 16 функциями, от `SUM` и `COUNTIF` до `IF` и `PMT`,
форматы чисел, дат и валют. Для выделенных ячеек сразу видны сумма, среднее и количество.
Открывает и сохраняет `.xlsx`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/leko-dark.png">
  <img src="docs/images/leko-light.png" alt="Leko: семейный бюджет, выделен столбец с формулами, внизу сумма, среднее и количество">
</picture>

## <img src="docs/images/icon-pona.png" alt="" width="32" height="32" align="top"> Pona

Заметки в Markdown. Знаки разметки видны, только пока курсор стоит внутри них, а текст остаётся таким, каким вы его набрали.
В режиме чтения (`⌘E`) выравниваются таблицы и отмечаются задачи.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/demo-dark.gif">
    <img src="docs/images/demo-light.gif" width="618" alt="В Pona набирают заголовок, жирный текст и список задач, включают режим чтения и отмечают первую задачу">
  </picture>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/pona-dark.png">
  <img src="docs/images/pona-light.png" alt="Pona: заметка со списком задач, у жирного слова под курсором видны звёздочки">
</picture>

## Установка

Нужны Mac с Apple Silicon и macOS 13 или новее. Проверялось на macOS 27.

1. Скачайте архив нужного приложения со [страницы выпусков](https://github.com/kotuke/tomo-lipu/releases/latest):
   `Nimi.zip`, `Leko.zip` или `Pona.zip`.
2. Откройте архив и перетащите приложение в «Программы» (Applications).

Выпуски подписаны сертификатом Developer ID и заверены Apple. Новые версии приложение находит и скачивает само,
а ставит при выходе или по кнопке **Restart to update**. Проверить вручную или выключить обновления:
меню приложения → **Check for Updates…**.

## Google

Nimi и Leko умеют работать с Google Docs и Google Sheets. Приложение ещё не прошло проверку Google,
поэтому войти могут только адреса, добавленные в список тестировщиков.

## Сборка

Нужны Rust и Xcode 27 или новее.

```sh
cargo test --workspace
./bundle.sh
```

`bundle.sh` собирает приложения в `dist` и увеличивает номер в `build-number`: он виден в About и отличает
новую версию от старой. Без сертификата Developer ID приложения получат локальную подпись и обновляться не будут.
Для Google нужен свой ключ OAuth типа Desktop в файле `google-client.json`, в Git он не попадает.

`fake-google` — поддельный Google для проверок на этом же компьютере, порт задаёт `SHELF_GOOGLE_PORT`.
`LEKO_LIBRARY`, `NIMI_LIBRARY` и `PONA_LIBRARY` подменяют папку с документами, `SHELF_ICLOUD` — папку iCloud,
`SHELF_UPDATE_PORT` — сервер обновлений.

Картинки в `docs/images` рисует `python3 scripts/readme-images.py` из настоящих окон с примерами документов.
Нужны Pillow и ffmpeg, а сами приложения на это время закройте. После заметных изменений интерфейса картинки
стоит обновить.

## Выпуск

1. `./release.sh` собирает, подписывает и заверяет приложения у Apple. Результат в `dist/release`.
2. Commit с новым `build-number` должен попасть в `main`.
3. `./release.sh --publish [файл с описанием]` выкладывает готовое на GitHub.

Установленные приложения читают `update.json` последнего выпуска и ставят только то, что подписано
тем же сертификатом Developer ID. Подробности в [updates.rs](shelf/src/updates.rs).

## Название

Tomo lipu на токипоне — библиотека, буквально «дом документов». Nimi — слово, leko — квадрат, pona — хороший, простой.

## Лицензия

[MIT](LICENSE). Лицензии библиотек и значков лежат в [LICENSES](LICENSES).
