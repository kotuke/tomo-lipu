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

const START_RU: &str = "# Знакомство с Поной

Пона хранит заметки в **обычном Markdown**. Знаки, которые делают текст жирным или превращают строку в заголовок, не видны, пока вы не поставите курсор *внутрь*.

## Попробуйте

- [x] Открыть эту заметку
- [ ] Нажать на **жирное слово** и увидеть его знаки
- [ ] Нажать Enter в конце этой строки, чтобы добавить задачу
- [ ] Нажать Tab, чтобы вложить её

## Что умеет

1. Заголовки, списки, задачи и цитаты
2. `код в строке` и блоки кода
3. [Ссылки](https://commonmark.org) и таблицы

> Что вы написали, то и останется в файле: экспорт ничего не меняет.

```rust
fn main() {
    println!(\"toki!\");
}
```

## Режим чтения

Нажмите Cmd+E, чтобы увидеть готовую страницу. Таблицы там выровнены, а задачи можно отмечать.

| Приложение | Что делает | Открывает |
|------------|------------|-----------|
| Ними       | документы  | `.docx`   |
| Леко       | таблицы    | `.xlsx`   |
| Пона       | заметки    | `.md`     |
";

const BREAD_RU: &str = "# Хлеб на закваске

Одна буханка, два дня, почти всё время ждём.

## Вечер пятницы

1. Подкормить закваску
2. Смешать **450 г** муки и **330 г** воды, оставить на час
3. Добавить 90 г закваски и 9 г соли
4. Складывать каждые полчаса, *четыре раза*

## Суббота

- [ ] Сформовать и дать отдохнуть 30 минут
- [ ] Печь под крышкой при 240 °C, 25 минут
- [ ] Снять крышку, ещё 20 минут

> Дайте полностью остыть. Правда.
";

const RELEASE_RU: &str = "# Перед выпуском

- [x] Поднять номер версии
- [x] Дополнить список изменений
- [ ] Поставить тег и отправить

```sh
git tag -a v1.4.0 -m \"v1.4.0\"
git push origin v1.4.0
```

## Если что-то не так

Вернуть прошлый тег. ~~Восстановить базу~~ Её структура в этот раз не менялась.
";

const READING_RU: &str = "# Что почитать

## Сейчас

- *Язык шаблонов*
  - остановился на главе 9
- *Азбука системного мышления*

## Потом

- *Дизайн привычных вещей*
- *Как учатся здания*
";

pub fn all(now: i64) -> Vec<Doc<Note>> {
    const DAY: i64 = 86_400_000;
    let doc = |id: &str, title: &str, days: i64, text: &str| Doc::new(id, title, now - days * DAY, Note::new(text));
    // Примеры на языке, с которым приложение открыли в первый раз. Потом это обычные заметки.
    if shelf::lang::is_russian() {
        return vec![
            doc("welcome", "Знакомство с Поной", 0, START_RU),
            doc("weekend-sourdough", "Хлеб на закваске", 1, BREAD_RU),
            doc("release-checklist", "Перед выпуском", 5, RELEASE_RU),
            doc("reading-list", "Что почитать", 12, READING_RU),
        ];
    }
    vec![
        doc("welcome", "Welcome to Pona", 0, START),
        doc("weekend-sourdough", "Weekend Sourdough", 1, BREAD),
        doc("release-checklist", "Release Checklist", 5, RELEASE),
        doc("reading-list", "Reading List", 12, READING),
    ]
}
