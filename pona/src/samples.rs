//! Заметки, с которыми Pona открывается в первый раз.

use shelf::Doc;

use crate::note::Note;

const START: &str = "# Welcome to Pona

Pona keeps your notes as **plain Markdown**. The signs that make text bold or turn a line into a heading stay out of sight until you put the caret *inside* them.

## Try it

- [x] Open this note
- [ ] Click a **bold word** and watch its signs come back
- [ ] Press Enter at the end of this line to add a task
- [ ] Press Tab to nest it

## What works

1. Headings, lists, tasks and quotes
2. `inline code` and code blocks
3. [Links](https://commonmark.org) and tables

> Whatever you write leaves as the same text: an exported file is exactly what you typed.

```rust
fn main() {
    println!(\"toki!\");
}
```

## Reading view

Press Cmd+E to see the finished page. Tables line up there, and tasks can be checked off.

| App  | Makes        | Opens   |
|------|--------------|---------|
| Nimi | documents    | `.docx` |
| Leko | spreadsheets | `.xlsx` |
| Pona | notes        | `.md`   |
";

const BREAD: &str = "# Weekend Sourdough

One loaf, two days, mostly waiting.

## Friday evening

1. Feed the starter
2. Mix **450 g** flour, **330 g** water and leave it for an hour
3. Add 90 g starter and 9 g salt
4. Fold every half hour, *four times*

## Saturday

- [ ] Shape and rest for 30 minutes
- [ ] Bake at 240 °C, lid on, 25 minutes
- [ ] Lid off, 20 more

> Let it cool completely. Really.
";

const RELEASE: &str = "# Release Checklist

- [x] Bump the version
- [x] Update the changelog
- [ ] Tag and push

```sh
git tag -a v1.4.0 -m \"v1.4.0\"
git push origin v1.4.0
```

## Rollback

Redeploy the previous tag. ~~Restore the database~~ The schema didn’t change this time.
";

const READING: &str = "# Reading List

## Now

- *The Timeless Way of Building*
  - stopped at chapter 9
- *How Buildings Learn*

## Later

- *A Pattern Language*
- *The Design of Everyday Things*
";

pub fn all(now: i64) -> Vec<Doc<Note>> {
    const DAY: i64 = 86_400_000;
    let doc = |id: &str, title: &str, days: i64, text: &str| Doc::new(id, title, now - days * DAY, Note::new(text));
    vec![
        doc("welcome", "Welcome to Pona", 0, START),
        doc("weekend-sourdough", "Weekend Sourdough", 1, BREAD),
        doc("release-checklist", "Release Checklist", 5, RELEASE),
        doc("reading-list", "Reading List", 12, READING),
    ]
}
