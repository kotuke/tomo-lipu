# Tomo Lipu

Три небольших приложения для Mac на Rust и [Rune](https://github.com/anomalyco/rune):

- **Nimi** — документы, открывает и сохраняет `.docx`;
- **Leko** — таблицы с формулами, открывает и сохраняет `.xlsx`;
- **Pona** — заметки в Markdown.

Правки сохраняются сами. Файлы из iCloud открываются прямо из боковой панели и сохраняются на месте.
Файлы Pages и Numbers открываются копией, для этого нужны сами Pages и Numbers.

Названия взяты из токипоны: nimi — слово, leko — квадрат, pona — хороший, простой.

## Установка

Нужны Mac с Apple Silicon и macOS 13 или новее. Проверялось на macOS 27.

Скачайте архив со [страницы выпусков](https://github.com/kotuke/tomo-lipu/releases/latest), откройте его
и перетащите приложение в «Программы» (Applications). Приложения не зависят друг от друга.

Новые версии приложение находит и скачивает само, а ставит при выходе или по кнопке **Restart to update**.
Проверить вручную или выключить обновления: меню приложения → **Check for Updates…**.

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

## Выпуск

1. `./release.sh` собирает, подписывает и заверяет приложения у Apple. Результат в `dist/release`.
2. Commit с новым `build-number` должен попасть в `main`.
3. `./release.sh --publish [файл с описанием]` выкладывает готовое на GitHub.

Установленные приложения читают `update.json` последнего выпуска и ставят только то, что подписано
тем же сертификатом Developer ID. Подробности в [updates.rs](shelf/src/updates.rs).

## Лицензия

[MIT](LICENSE). Лицензии библиотек и значков лежат в [LICENSES](LICENSES).
