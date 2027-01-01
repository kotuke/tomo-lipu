<div align="center">

<img src="docs/images/icon-nimi.png" alt="Nimi icon" width="96" height="96">&nbsp;&nbsp;
<img src="docs/images/icon-leko.png" alt="Leko icon" width="96" height="96">&nbsp;&nbsp;
<img src="docs/images/icon-pona.png" alt="Pona icon" width="96" height="96">

# Tomo Lipu

**Documents, spreadsheets and notes for the Mac.**<br>
Three small native apps for Word, Excel and Markdown files,
on your Mac, in iCloud Drive, in Google Drive and on WebDAV servers.

[![Latest release](https://img.shields.io/github/v/release/kotuke/tomo-lipu?label=release&color=4b6bfb)](https://github.com/kotuke/tomo-lipu/releases/latest)
![macOS 13 or later on Apple silicon](https://img.shields.io/badge/macOS%2013%2B-Apple%20silicon-black?logo=apple)
![Written in Rust](https://img.shields.io/badge/Rust-2024-b7410e?logo=rust)
![Signed with Developer ID and notarized](https://img.shields.io/badge/Developer%20ID-signed%20%26%20notarized-1f6feb?logo=apple)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.png">
  <img src="docs/images/hero-light.png" alt="The three apps side by side: a monthly budget in Leko, a document in Nimi and a note in Pona">
</picture>

[Download](https://github.com/kotuke/tomo-lipu/releases/latest) · [Website](https://kotuke.ru/tomo-lipu/en/) · [Questions and bugs](https://github.com/kotuke/tomo-lipu/issues)

</div>

The apps don't depend on each other: install one or all three. They are written
in Rust with [Rune](https://github.com/anomalyco/rune).

| App | Opens and saves | Opens as a copy | Works with |
| --- | --- | --- | --- |
| **Nimi** | `.docx` | `.doc`, `.rtf`, `.odt`; `.pages` from iCloud Drive or a server | iCloud Drive, WebDAV, Google Docs |
| **Leko** | `.xlsx`, `.numbers` | `.csv`, `.xls`, `.ods` | iCloud Drive, WebDAV, Google Sheets |
| **Pona** | `.md`, `.markdown`, `.mdown`; `.txt`, `.log`, `.json`, `.xml` and other plain text | – | iCloud Drive, WebDAV |

Leko reads and edits Numbers files by itself, Apple's app isn't needed. Both single
files and **Numbers packages** (folders ending in `.numbers`) open as one workbook.
Expand the workbook row in the sidebar to see its sheets. Select a sheet to see
its table tabs. The table menu below
the grid lists all sheets and tables with their original names, even when the
sidebar is hidden. Search covers the whole workbook. Saving keeps one file and
uses the original sheet and table identifiers. Older local copies without these
identifiers keep their previous tabs. Open the original again for the grouped view.

Tables show the background of their Numbers sheet behind transparent cells.
Solid colors, linear and radial gradients, and embedded raster images are
supported. The background spans the visible grid, including frozen cells.
Pictures can use their original size, stretch, tile, cover, or fit. Gradients
with more than 16 stops are approximated. Images over 16 MiB (64 MiB total),
missing assets and unsupported formats fall back to white. Only the first
frame is shown. Editing a cell keeps the original background in the file.
To see backgrounds missing from an old imported copy, save your changes
and reopen the original.

For password-protected Numbers files, enter the password and choose **Unlock**.
Edits go back to the original with the same password. The unlocked workbook
and its password stay in memory. Reopen the file after restarting and enter
the password again. Export and upload to other accounts are disabled.
If the original changes elsewhere, saving stops. Copy any edits you want to
keep before discarding them and reopening the file. Both single-file archives
and macOS packages with an embedded `Index.zip` are supported for `.iwpv2`.
The optional `numbers_password_keeps_original_protected` test reads the demo password,
a NUL byte and the encrypted book from standard input. Use public test data only.

For ordinary files, import opens a local copy. From the iCloud sidebar, Leko keeps the package format
and puts the original package in `Originals` on the first save. Download the whole
package first. It can contain up to 100 MiB of data, 20,000 items and eight levels
of subfolders, without links. Saving in place requires a Mac and a volume that
supports cloning and atomically swapping folders. If the package can't be safely
replaced, edits stay on this computer. Use **Export…** to save an Excel copy.
On Windows, downloaded iCloud packages open as local copies; downloaded single
files can still be edited in place.

Some things can only be changed in Numbers: formulas that use other
tables or whole columns, the list of sheets, and the rows and columns of tables with
filters, conditional highlighting or categories, or of tables that formulas elsewhere
use. In a Numbers file, only header rows and columns can be frozen. Change borders
and hide or show rows in Numbers itself. Leko says so instead of saving a damaged file.

Files from Word and Excel 97–2003, RTF and OpenDocument open without any other
program. Edits stay in the copy on your Mac, the original file doesn't change, and
Export… saves the copy as `.docx` or `.xlsx`. From Word 95 and older only the text is
read. Files with a password aren't supported.

Pages files are converted by Pages, so it must be installed. A CSV file can't hold
formatting or formulas, so Leko opens it as a copy too, and File → **Export…** saves
a sheet back as `.csv`.

## Highlights

- **English and Russian.** The apps follow the system language, and you can switch in
  Settings. In Russian, numbers, dates and formulas are written the Russian way:
  `12 500,50 ₽`, `10.04.2027`, `=IF(A1>0,5;1;2)`. Files stay the same in both languages.
- **Saves as you type.** Your documents are in the sidebar, with search across
  all of them. Local saves are scheduled after a 0.4-second pause or after two
  seconds of continuous editing. A crash can still lose input since the last save.
- **Find and replace.** `⌘F` in all three apps, `⌘G` for the next match and `⌥⌘F` to
  replace. Leko looks in every sheet of the workbook: at what cells show, and at
  formulas when you start with `=`. Replace All is undone in one step.
- **iCloud Drive.** Your folders appear in the sidebar. Edits go into the same
  file, and its original version stays in
  `~/Library/Application Support/<app>/Originals`.
- **Any WebDAV server.** Connect Nextcloud or another server in Settings with its
  address and an app password, and its folders appear in the sidebar. Edits go into the
  same file, and new documents can be saved to any folder there. If someone else has
  changed a file, the app asks which version to keep. Files up to 100 MiB can be opened.
  In large trees, open a folder to load its contents. Search covers loaded folders only.
  The password stays in the Keychain, and addresses without encryption are refused.

  Before the first upload, the app saves the destination with the local document.
  If you quit, it retries at the same path when you reopen the app. If the server
  may already have received the file, check it there: the app keeps your local copy
  rather than overwriting that file or making a duplicate. For an existing file
  edited as a whole, the app records the account, size and SHA-256 of the outgoing
  bytes before PUT. If the reply is lost, a matching download confirms the save
  without a second PUT. A different revision still requires a choice. Sign in again
  after an authentication failure. If you need write access, ask the owner, then
  select the status to retry. Connection failures retry automatically.
- **Google Docs and Google Sheets.** Choose files in Google's own window, and
  they appear in the sidebar. The apps can't see the rest of your Drive. Edits
  sync both ways, and those made offline are sent later. If the same place was
  changed here and in Google, the app asks which version to keep. After signing in
  again, you don’t have to retype edits that Google refused. Before writing values,
  Leko rechecks the affected cells in one request. Sheets can’t condition a write
  on a revision, so a change made between this check and the write can still be lost.
  Sign-in is [limited to test users](#google) for now.
- **Leaves the rest of the file alone.** In Word, Excel and Numbers files opened from
  iCloud Drive or a server, only what you edited changes. If an edit would damage something
  the app doesn't show, such as a picture or a footnote, it isn't saved and the
  app tells you why.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/features-dark.png">
  <img src="docs/images/features-light.png" alt="iCloud folders and Google Drive files in Nimi's sidebar, the number format menu in Leko, Markdown signs at the caret and a table in Pona's reading view">
</picture>

## <img src="docs/images/icon-nimi.png" alt="" width="32" height="32" align="top"> Nimi

Documents with headings, lists, quotes, links, colors and tables. Pick a font and
size for a selection or the current paragraph. Type a size in points or choose one
from the list. A missing font keeps its name and uses a substitute on screen.
Align paragraphs left, center, right or justified (`⌘⇧L`, `⌘⇧E`, `⌘⇧R`, `⌘⇧J`).
In a narrow window, use **More** for text formatting and alignment.
A word count and the reading time are always in view.

The table button inserts a 3 × 3 table. Inside a cell, the same button lets you add,
select or remove rows and columns, select the whole table for copying, or delete it.
Use Tab and Shift+Tab to move between cells, Return for another paragraph and Esc
to continue below the table. Find and Replace includes text in cells.

Word files keep unedited parts, including content Nimi cannot display. Merged
cells can be read and edited; change the structure of a merged table in the
original app. Nested Word tables appear as text inside the outer cell. Google Docs
shows a placeholder for tables with nested or unsupported content. A newly
inserted Google table syncs in two steps: the grid first, then its contents.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/nimi-dark.png">
  <img src="docs/images/nimi-light.png" alt="Nimi: a document with headings and lists, iCloud folders and Google Drive files in the sidebar">
</picture>

## <img src="docs/images/icon-leko.png" alt="" width="32" height="32" align="top"> Leko

Spreadsheets with formulas and number, percent, date and currency formats,
from dollars to rubles and yen.
A workbook has as many sheets as you need, with tabs below the grid, and formulas
reach across them: `=SUM(Budget!B2:B9)`. Type `=` and click a cell on any sheet to
put its address in. Rename a sheet, and the formulas follow.
`⌃Page Up` and `⌃Page Down` move between sheets.

When you insert a row or column in an Excel file, blank cells keep the neighboring
formatting, including alignment stored in the first style of a Calc workbook.
Leko reads indexed colors from the workbook palette in Excel files. Older local
copies linked to files refresh on opening. If an old copy has several pending row
or column shifts including an insertion, and the affected sheet uses custom indexed
colors, Leko can refuse the save rather than guess which colors to copy.

Use **Cell Layout** to wrap text, draw borders, align text vertically or merge cells.
In a narrow window the same menu also holds the buttons for bold and italic text, colors and alignment.
Merging won’t discard values. Drag the lower edge of a row number to set its height,
or double-click it to fit wrapped text again. **Rows and Columns** can freeze the
first row, the first column, or everything above and to the left of the active cell.

**Sort and Filter** uses the active column. Select one cell for the surrounding table,
or select a range. Freeze the header first if it looks just like the data. Sort moves
styles and adjusts relative references. Choose a displayed value to show only matching
rows. The file stores hidden rows, not a live rule. **Show All Rows** also reveals rows
hidden before filtering. Copy and the selection totals skip hidden rows; `SUM` still
counts them.

Select a range and choose **Insert Chart** (under **More** in a narrow window).
Column, bar, line, area, pie, doughnut and scatter charts use the first row or
column for labels. Hover over a point to see its value. Drag a chart to move it,
drag a corner to resize it, or press Delete to remove it. Undo works for all three.

Embedded Excel charts follow edits to their source cells, even on another sheet.
Leko also reads stacked charts, bubble and radar charts and combinations with two
axes. If a reference can't be read, Leko uses the values saved in the chart.
Unsupported kinds keep their place as labeled frames. Grouped charts are read-only.
Google Sheets supports viewing and moving embedded basic and pie charts, and
Numbers charts are shown read-only, alongside their source table when known.

Right-click a cell, a row number or a column letter to add or delete rows and
columns, or press `⌥` with an arrow to add one on that side. Formulas on every sheet
follow. Merged cells, charts and conditional formatting in the file move along.
Select several rows to add as many at once.

Leko calculates 200 functions. Start typing a name in English or Russian (`VLOOKUP`
or `ВПР`), choose with the arrow keys and press Tab or Enter to insert it.
For example, `=XLOOKUP(A2,D2:D9,E2:E9,"Missing")` finds a price by name, and
`=SUMIFS(B2:B9,A2:A9,"Tea*",B2:B9,">0")` adds positive amounts for names starting
with Tea. `?` matches one character; `~*` matches a literal asterisk.

Dates use Excel serial numbers, so `=TODAY()+7` is a week from today and
`=TEXT(A2,"yyyy-mm-dd")` formats a date as text. `TODAY`, `NOW`, `RAND` and
`RANDBETWEEN` refresh when you open or edit a workbook. Array constants and
calculations like `=SUMPRODUCT((A2:A9>0)*B2:B9)` work inside formulas; results
don't spill into adjacent cells. `INDIRECT` uses A1 addresses. When Leko can't
reproduce a saved Excel result, it shows the saved value instead.

Select cells to see their sum, average and count. A sheet holds up to 10,000 rows
and 702 columns (up to ZZ), and Leko says so when a file has more.

CSV files from Excel, Google Sheets and other programs open with the right columns
and letters: Leko works out the separator and the encoding. Values such as `007`,
long card numbers or `03/04/2026` stay as they are in the file.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/leko-dark.png">
  <img src="docs/images/leko-light.png" alt="Leko: a monthly budget with a column of formulas selected and its sum, average and count below">
</picture>

## <img src="docs/images/icon-pona.png" alt="" width="32" height="32" align="top"> Pona

Notes in Markdown. The signs show only while the caret is inside them, and the
text stays exactly as you typed it. Tables are shown as tables: click a cell to edit
it, press Tab to move on, right-click to add or delete rows and columns. In the reading
view (`⌘E`) tasks can be checked off.

Plain text files open without Markdown and are saved in the encoding they came in:
UTF-8, UTF-16, Windows-1251, Windows-1252, CP866 or KOI8-R. If Pona guessed the
encoding wrong, pick another one in the toolbar. Even if you remove all non-ASCII
characters, Pona remembers the encoding in the local document. When a short edit
looks like another single-byte encoding, Pona checks the encoded bytes before saving.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/demo-dark.gif">
    <img src="docs/images/demo-light.gif" width="618" alt="Typing a heading, bold text and a task list in Pona, then switching to the reading view and checking off the first task">
  </picture>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/pona-dark.png">
  <img src="docs/images/pona-light.png" alt="Pona: a note with a task list; the bold word at the caret shows its asterisks">
</picture>

## Install

You need a Mac with Apple silicon and macOS 13 or later. The apps are tested on macOS 27.

1. Download the app you want from the
   [latest release](https://github.com/kotuke/tomo-lipu/releases/latest):
   `Nimi.zip`, `Leko.zip` or `Pona.zip`.
2. Open the archive and drag the app to Applications.

Releases are signed with Developer ID and notarized by Apple. Each app finds and
downloads new versions itself and installs them when you quit or click
**Restart to update**. To check by hand or turn updates off, open **Settings** with
the gear in the sidebar or Cmd+,.

## Google

Choose **Connect Google Drive™** in the sidebar or use the File menu.
The browser confirms receipt of a response, not a successful connection.
Return to the app to check the result, including any missing permissions.
See [Google API response fields](docs/google-fields.md) for what each editor reads.

Google Drive is a trademark of Google LLC. The [product logo](https://www.gstatic.com/images/branding/productlogos/drive_2026/v2/web-64dp/logo_drive_2026_color_2x_web_64dp.png)
in `shelf/assets/google-drive.png` is used unchanged under the
[Google Drive brand guidelines](https://developers.google.com/workspace/drive/api/guides/branding).
The former `shelf::icons::GOOGLE` and `FILE_GOOGLE` SVGs are no longer provided.

Nimi edits Google Docs and Leko edits Google Sheets. Choose File → **Open from Google
Drive…**, sign in and pick your files. The apps get access only to the files you pick
and the ones they create ([`drive.file`](https://developers.google.com/workspace/drive/api/guides/api-specific-auth)).
To check which account is connected, the apps request only its email address
from Drive’s `about` endpoint, both at sign-in and when listing files.
The [privacy policy](https://kotuke.ru/tomo-lipu/en/privacy/) says what happens to them.

Google hasn't verified the apps yet, so only accounts on the test user list can sign in.

### Optional catalog for apps using `shelf`

Nimi and Leko keep using the picker. A host that edits both formats can opt into a
separate **Connect Catalog…** choice with `with_google(…).with_drive_catalog()`.
The user must explicitly approve a new desktop sign-in, without the picker:
`drive.metadata.readonly` (restricted), `documents` and `spreadsheets` (sensitive).
Configure and verify these permissions with Google before distribution. The picker
continues to request only `drive.file`; sign out to return to it.

The catalog lists Google Docs and Sheets in **My Drive** and **Shared with me**,
not every shared drive or binary office file. Search matches names, including files
in collapsed folders. The initial scan reads metadata, not document content. While
the app is running, Refresh and periodic checks use the Drive change log. A restart
normally loads the cached tree and starts a new scan. By default the list and opened files are stored
locally; tokens stay in the system credential store. Rename files in Google Drive.
If a document fetch first reports a listed file as missing, the app checks the catalog
for permission changes. A file still listed as view-only shows “Google Drive: read only”.
If the catalog marks a file as view-only or a refresh removes it from the list,
the next edit makes a local copy. All changes in that copy stay on this computer,
even if access returns. If you make no further edits, earlier unsent changes can
still sync when access returns. A failed refresh alone doesn’t break the link.

### Google data controls for host apps

Call `with_google_controls()` after enabling Google and before enabling any server.
This opt-in policy also covers `drive.file`. The file index stays in memory; only
connection mode and account are saved in `google.state`. Previously opened working
copies still support offline edits. `Doc::google_origin()` remains true after
unlinking or losing write access. Direct server uploads are disabled for these
copies, including old queued uploads. Hosts should check this flag before using
other external services and explain their offline-copy policy before consent.
Older copies detached without a provenance flag and files re-imported from a
user export cannot always be identified.

Before downloading or syncing content, the worker checks the individual file’s
`canDownload` and `canCopy` capabilities. A missing or negative flag stops the
operation. When importing a shared file, the user must also confirm that its owner
allows offline storage. The worker checks the flags again after confirmation.
The worker rechecks both capabilities before exporting any linked copy, including
older records and files first created locally and later synced. A detached working
copy has no live link to check. The user must confirm permission to export it.
The check does not retroactively erase existing offline data or external exports.

Each desktop picker request opens an explanation before starting a new consent
flow, even for a connected account. Cancelling it does not open the browser.

With controls enabled, sign-out asks before permanently removing working copies.
Export any local changes first. On `invalid_grant` during refresh, synced downloads
are removed; uncertain changes, local originals and detached copies require a
decision before reconnecting. An unconfirmed rename alone counts as an edit.
Cancelling an export never authorizes deletion. After a restart, only a download
marked as synced in the saved record and still matching its saved base qualifies
for automatic cleanup. Older records without that confirmation are handled
conservatively. A temporary file from an interrupted save is removed only if its
contents match the saved document. Cleanup never doubles as a successful network sync.
The notice reports the number of synced downloads removed in this pass and
the number of copies left for review after the library is saved.

Exports are staged under a random name beside the destination and then renamed.
A failed write leaves the destination intact. A crash may leave the staging file
in that directory. The system temporary directory is no longer used for this step.
Access can expire as well as be revoked. A temporary network failure is not a
revocation. In either mode, if credential removal or Google revocation fails at
sign-out, the app reports the outcome and manual steps. Revocation can affect
other clients of the same Google project for that account.

The worker records `invalid_grant` in an empty `.google-revoked` file before
removing the saved sign-in. If recording fails, it leaves the credential in
place and reports the problem. Confirmed sign-out uses `.google-sign-out`
before deleting copies. After an interruption, startup checks both markers
before allowing sync or sign-in. It asks again about remaining edits, not
about copies already removed. A missing connection alone does not authorize
deletion. A host with staged writes can implement
`LibraryStorage::prepare_google_cleanup` to check them before deletion; an
error stops cleanup. Keep the whole library together during recovery.

With Google controls enabled, an interrupted or unconfirmed sign-out with no
copies left requires a manual check of Google connections and the credential
store. **Later** postpones this step. **I checked access** also verifies that
the saved sign-in is absent before clearing the marker. Restarting the app
does not retry revocation against a replacement login.

## Build

You need Rust and Xcode 27 or later.

```sh
cargo test --workspace
./bundle.sh --install
```

For compatibility tests, use disposable directories of sample files, one format per
folder. Run `OFFICE=/path/to/samples cargo test -p leko --lib real_spreadsheets -- --ignored`
for Numbers or replace `real_spreadsheets` with `real_workbooks_take_new_rows` for XLSX.
For DOCX tables, set `OFFICE` and `OUT` (an empty output folder) and run
`cargo test -p nimi --lib real_word_tables -- --ignored`. A refused edit is reported
separately from a mismatch after saving, which fails the test.

`--install` replaces the apps in `/Applications` and quits them first if they are running.
Always run a build from there: a second copy elsewhere adds another icon to the Dock.

`bundle.sh` puts the apps in `dist` and raises the number in `build-number`, which
About shows and which tells a new version from an old one. Without a Developer ID
certificate the apps are signed locally and don't update themselves. Google needs
your own OAuth key of the Desktop type in `google-client.json`, which Git ignores.
Its project needs the Drive, Docs, Sheets and Picker APIs turned on.

`SHELF_LANG=ru` or `SHELF_LANG=en` picks the interface language. Russian strings are in
`shelf/src/lang/russian.rs`, and a test fails if one is missing.

`fake-google` is a stand-in for Google that runs on your Mac; `SHELF_GOOGLE_PORT`
sets its port in the apps. `LEKO_LIBRARY`, `NIMI_LIBRARY` and `PONA_LIBRARY` replace
the documents folder, `SHELF_ICLOUD` the iCloud folder and `SHELF_UPDATE_PORT` the
update server. With `SHELF_KEYS=memory` the server password is kept in memory instead of
the Keychain.

`leko`, `nimi` and `pona` are libraries with a small app on top, so other programs can
use the editors in their own windows. `together` holds all three in one window: it is a
test and an example. One window can hold documents of different kinds, and a server the
program knows in advance can ask people to sign in with a browser instead of a password
(`shelf::browser::Service`). Set `max_upload_mib` to the server’s write limit, or
`None` if unknown. The app warns when opening a larger editable file and checks
its actual size before sending it. Each editor also has commands for scripts and assistants, such as
`read`, `replace` and `write`, with JSON schemas and one undo step per answer; see
[commands.rs](shelf/src/commands.rs). Start a multi-step edit only if
`Library::hold_back(Some(id))` succeeds. Call `hold_back(None)` on success or
`interrupt()` on an incomplete reply. Closing waits for a running edit. A checkpoint
contains both the draft and the previous content in one atomic file (version 2,
which older readers skip). After a crash the draft stays local until the person
accepts it or restores the previous version. **Later** leaves sync paused for that
document only. Select **Review unfinished changes** in the sidebar to decide.
After the choice is saved, the ordinary format (version 1) and conflict checks resume.

In [Nimi commands](nimi/src/commands.rs), `table` is the paragraph number returned
by `read`. Use `read` with `table` for cells, or add `row` and `column` (both
one-based) to address paragraphs in a cell. `insert` with `after` and a rectangular
`rows` array of strings creates a table, or inserts rows if `table` is given.
`remove` with `table` and `from`/`to` removes rows. `style` takes `align` (`left`,
`center`, `right`, `justify`), `font`, and `size` in points or `halfPoints` for
half-point sizes. Use `text` for a unique fragment of a paragraph when setting
font or size. Hosts that wrap `shelf::Body` should forward `mend` as well as
`is_outdated` to the active editor.

The code also builds for Windows from a Mac with `cargo xwin build --target
x86_64-pc-windows-msvc`, given LLVM and lld from Homebrew. There are no Windows releases.

`python3 scripts/readme-images.py` draws the pictures in `docs/images` from the real
windows with sample documents. It needs Pillow and ffmpeg. Quit the apps first, and run
it again after visible changes to the interface.

### Optional library storage for hosts

Nimi, Leko and Pona still use `Library::open` and keep ordinary files.
A host can instead call `Library::open_with_storage(folder, samples, storage)`
with an `Arc<dyn shelf::LibraryStorage>`. The host supplies any encryption and
key management. The library never falls back to ordinary writes in this mode.

- `read` and `write` receive absolute paths for `*.json`, `google.state`,
  `icloud.state`, `server.state` and `server-address.state`. Create missing
  directories and replace files atomically, protecting temporary data too.
  Keep the same filenames: `shelf` still lists, trashes and removes files directly.
- Opening checks all four connection files, even before `with_google`,
  `with_icloud` or `with_server`. Return `NotFound` only for a missing file.
  Missing or empty state is optional. Other read errors, missing documents
  found during enumeration, and invalid data stop opening without writes.
- `backup(name, data)` receives the original filename (not a path) and bytes
  before the first overwrite. Store the copy under a protected name in
  `Originals`. Calls can run on worker threads and repeat after a failed save.
  Numbers packages arrive as ZIP bytes. Use `shelf::read_numbers_package(path)`
  for existing package directories. External files and exports remain in their
  native formats. iCloud replacements are staged beside the external file.
- `Body::prepare_save` runs before each local document serialization. Use it
  to persist separate data before saving references to it. An error prevents
  that write and leaves the previous version intact.

Window placement, language, hidden offers and update flags remain ordinary files.

## Release

1. `./release.sh` builds, signs and notarizes the apps into `dist/release`.
2. The commit with the new `build-number` has to reach `main`.
3. `./release.sh --publish [notes file]` publishes the result on GitHub.
4. If features or the interface changed, update the [website](https://kotuke.ru/tomo-lipu/en/): its repository
   describes how in `docs/howto-app-sites.md`.

Installed apps read `update.json` from the latest release and install only what is
signed with the same Developer ID certificate. See [updates.rs](shelf/src/updates.rs).

An app built on `shelf` can keep its releases on its own server instead, for Windows too:
the list of versions is signed with an Ed25519 key, and the app installs only a file whose
size and SHA-256 match that list. See `Feed` in the same file. An app that opens several
kinds of documents can connect them all to Google at once, as [together](together/src/lib.rs) does.

## Name

*Tomo lipu* is Toki Pona for a library, literally "a house of documents". *Nimi* means
word, *leko* means square, and *pona* means good or simple.

On a Mac set to Russian, Finder, the Dock and the menu bar call the apps Ними, Леко and Пона.

## License

[MIT](LICENSE). The licenses of the libraries and icons are in [LICENSES](LICENSES).
