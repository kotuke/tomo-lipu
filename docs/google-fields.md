# Google Docs and Sheets response fields

These `fields` selectors limit what the editors download when opening or
refreshing a file. They do not change OAuth permissions. The examples below
use the [Docs](https://developers.google.com/workspace/docs/api/how-tos/field-masks)
and [Sheets](https://developers.google.com/workspace/sheets/api/guides/field-masks)
read syntax: commas separate fields, dots select descendants and parentheses
group fields under the same parent.

## Drive permissions for offline copies

With `with_google_controls()`, the worker calls `files.get` with
`supportsAllDrives=true` and `capabilities(canDownload,canCopy)` before reading
content. The first check for a new download also asks for `name,ownedByMe` to
identify shared files and display their names before asking the user. The absence
of `ownedByMe` requires the same confirmation as a shared file. The capability
checks are independent of the file list and of edit access. See the
[Drive download guidance](https://developers.google.com/workspace/drive/api/guides/manage-downloads)
and the [Files resource](https://developers.google.com/workspace/drive/api/reference/rest/v3/files).

## Docs: keep edit positions valid

[Nimi](../nimi/src/docs.rs) requests the document title, `revisionId` for
conditional writes and the tab tree. It uses `includeTabsContent=true` and
`SUGGESTIONS_INLINE` so suggestions occupy their original UTF-16 positions.
For each tab it selects the ID and title, `documentTab.body.content`, `lists`
and the named style type, font family and size. It does not need separate
headers, footers, footnote bodies or object dictionaries to show placeholders.

Three selections intentionally keep complete branches:

- **`body.content`** includes indices, paragraph elements, suggestion IDs and
  table structures. Unknown objects still occupy space. Filtering them out
  could shift subsequent edits or make a complex table look safe to change.
- **`lists`** is a map keyed by document-specific IDs. Nimi looks up the glyph
  type at the bullet's nesting level. The Docs guide does not specify a field
  path for selecting that property across arbitrary map keys.
- **`childTabs` beyond the third level** stays intact. The selector repeats
  the same narrow fields at all [three levels supported by the Docs UI](https://support.google.com/docs/answer/15499791?hl=en).
  The [API models children recursively](https://developers.google.com/workspace/docs/api/how-tos/tabs)
  but documents no recursive field selector. If a deeper tree arrives, Nimi
  receives those descendants in full, including any additional tab metadata,
  rather than silently losing them. The reader continues through the tree.

## Sheets: separate the outline from the grid

[Leko](../leko/src/sheets.rs) requests sheet titles only in `spreadsheets.get`,
where it also gets sheet IDs, types, dimensions and embedded charts. Chart
sources use those titles to resolve references across sheets. The spreadsheet
title comes only from the subsequent `spreadsheets.getByDataFilter` response.
Both reads need IDs and dimensions: first to bound the ranges, then to match
and size the grids returned with the cells.

- For charts, Leko reads the ID, overlay position, title and alternative text.
  It selects only the basic and pie chart fields used for plotting: type,
  legend, stacking, header count, source ranges, series colors and pie hole
  as applicable. An unsupported chart can have no selected `spec` fields.
  Its ID and overlay still give Leko a frame it can move without rewriting
  the original specification.
- The grid request includes entered values (including formulas), calculated
  and displayed values, number formats, supported cell styles, merges, frozen
  panes, row and column sizes and hidden rows. The [field mask selects grid data](https://developers.google.com/workspace/sheets/api/reference/rest/v4/spreadsheets/getByDataFilter)
  without `includeGridData`.
- Before writing values, a separate filtered read checks affected ranges using
  only sheet IDs, dimensions, grid offsets, entered values and their number
  formats. Recalculation alone is not a conflicting edit.

## Verification

The field paths were checked against the public [Docs v1](https://docs.googleapis.com/$discovery/rest?version=v1)
(revision `20261217`) and [Sheets v4](https://sheets.googleapis.com/$discovery/rest?version=v4)
(revision `20261216`) discovery schemas. The adapter tests check the decoded
HTTP selectors against `fake-google` and exercise a five-level tab tree and a
chart without a returned `spec`. They do not require a Google account or
simulate Google's full field-mask parser.
