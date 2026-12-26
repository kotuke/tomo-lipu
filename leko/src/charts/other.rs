//! Google и Numbers: описание переводим в общий вид, оригинал остаётся на своём месте.

use super::*;
use crate::sheets::{at, list, number, read_color, sheet_id, string};
use spec::{Paint, Stack};

fn make(key: String, place: Place, plot: Option<Plot>, title: String, side: Option<Side>) -> Chart {
    let Some(mut plot) = plot else { return Chart::strange(key, "other", Some(title), place) };
    let mut axes = Vec::new();
    if plot.is_round() {
        plot.vary = true;
    } else {
        plot.axes = vec![1, 2];
        let (a, b) = if plot.flat { (Side::Left, Side::Bottom) } else { (Side::Bottom, Side::Left) };
        let scale = if matches!(plot.kind, Kind::Scatter | Kind::Bubble) { Scale::Value } else { Scale::Category };
        axes.push(Axis::new(1, scale, a, 2));
        axes.push(Axis { grid: true, ..Axis::new(2, Scale::Value, b, 1) });
    }
    let title = (!title.is_empty()).then_some(Caption { words: Words::Own(title), color: None });
    let legend = side.map(|side| Legend { side, hidden: Vec::new() });
    let spec = Spec { plots: vec![plot], title, axes, legend, ..Spec::default() };
    spec.xml().and_then(|xml| Chart::new(key.clone(), xml, ACCENTS, place).ok()).unwrap_or_else(|| Chart::strange(key, "other", None, place))
}

/// GridRange не включает правую и нижнюю границу. Первая строка ряда часто отдана легенде.
fn source(data: Option<&Json>, sheets: &[&Json], head: usize) -> (Source, Source) {
    let mut name = Source::default();
    let mut parts = Vec::new();
    let ranges = data.and_then(|d| d.get("sourceRange")).into_iter().flat_map(|d| list(d, "sources"));
    for r in ranges {
        let id = number(r, &["sheetId"]) as i64;
        let Some(sheet) = sheets.iter().find(|s| sheet_id(s) == id) else { continue };
        let title = sheet_ref(&string(sheet, &["properties", "title"]));
        let mut a = Pos::new(number(r, &["startRowIndex"]), number(r, &["startColumnIndex"]));
        let end = |key, size, limit| {
            r.get(key).and_then(Json::as_u64).map_or_else(|| number(sheet, &["properties", "gridProperties", size]), |v| v as usize).min(limit)
        };
        let rows = end("endRowIndex", "rowCount", ROWS);
        let cols = end("endColumnIndex", "columnCount", COLS);
        if rows <= a.row || cols <= a.col {
            continue;
        }
        if head > 0 && parts.is_empty() {
            name = Source::of(format!("{title}!{a}"));
            if cols - a.col > rows - a.row {
                a.col += head;
            } else {
                a.row += head;
            }
        }
        if rows > a.row && cols > a.col {
            parts.push(format!("{title}!{a}:{}", Pos::new(rows - 1, cols - 1)));
        }
    }
    let vals = if parts.is_empty() { Source::default() } else { Source::of(parts.join(",")) };
    (name, vals)
}

pub(crate) fn google(c: &Json, sheets: &[&Json]) -> Option<Chart> {
    let key = format!("google:{}", c.get("chartId")?.as_i64()?);
    let pos = at(c, &["position", "overlayPosition"])?;
    let px = |key, default| pos.get(key).and_then(Json::as_f64).map_or(default, |v| v as f32);
    let at = Pos::new(number(pos, &["anchorCell", "rowIndex"]), number(pos, &["anchorCell", "columnIndex"]));
    let from = Corner { at, dx: px("offsetXPixels", 0.), dy: px("offsetYPixels", 0.) };
    let extent = Extent::Size([px("widthPixels", 600.), px("heightPixels", 371.)]);
    let place = Place { from, extent, stick: Stick::Move };
    let spec = c.get("spec")?;
    let basic = spec.get("basicChart");
    let pie = spec.get("pieChart");
    let title = string(spec, &["title"]);
    let side = match basic.or(pie).map(|p| string(p, &["legendPosition"])).as_deref() {
        Some("NO_LEGEND") => None,
        Some("BOTTOM_LEGEND") => Some(Side::Bottom),
        Some("TOP_LEGEND") => Some(Side::Top),
        Some("LEFT_LEGEND") => Some(Side::Left),
        _ => Some(Side::Right),
    };
    let plot = if let Some(p) = pie {
        let hole = p.get("pieHole").and_then(Json::as_f64).unwrap_or_default() as f32;
        let mut plot = Plot::new(if hole > 0.0 { Kind::Doughnut } else { Kind::Pie });
        plot.hole = hole;
        let cats = source(p.get("domain"), sheets, 0).1;
        let vals = source(p.get("series"), sheets, 0).1;
        plot.series.push(Series { cats, vals, ..Series::default() });
        Some(plot)
    } else {
        basic.and_then(|p| {
            let kind = string(p, &["chartType"]);
            let mut plot = Plot::new(match kind.as_str() {
                "BAR" | "COLUMN" => Kind::Bar,
                "LINE" => Kind::Line,
                "AREA" | "STEPPED_AREA" => Kind::Area,
                "SCATTER" => Kind::Scatter,
                _ => return None,
            });
            plot.flat = kind == "BAR";
            plot.markers = kind == "SCATTER";
            plot.stack = match string(p, &["stackedType"]).as_str() {
                "STACKED" => Stack::Sum,
                "PERCENT_STACKED" => Stack::Percent,
                _ => Stack::None,
            };
            let head = number(p, &["headerCount"]).min(ROWS);
            let cats = source(list(p, "domains").next().and_then(|d| d.get("domain")), sheets, head).1;
            for (idx, s) in list(p, "series").enumerate() {
                let (name, vals) = source(s.get("series"), sheets, head);
                let mut series = Series { idx, name, vals, cats: cats.clone(), ..Series::default() };
                if let Some(color) = read_color(s.get("colorStyle")) {
                    let paint = Paint::Solid(color, 1.0);
                    if plot.kind == Kind::Line {
                        series.look.line = paint;
                    } else {
                        series.look.fill = paint;
                    }
                }
                plot.series.push(series);
            }
            Some(plot)
        })
    };
    let mut chart = make(key, place, plot, title, side);
    chart.about = string(spec, &["altText"]);
    chart.accents = [0x4285F4, 0xEA4335, 0xFBBC04, 0x34A853, 0xFF6D01, 0x46BDC6];
    Some(chart)
}

pub(crate) fn position(c: &Chart, sheet: i64) -> Option<Json> {
    let id = c.key.strip_prefix("google:")?.parse::<i64>().ok()?;
    let Corner { at, dx, dy } = c.place.from;
    let Extent::Size([w, h]) = c.place.extent else { return None };
    Some(json!({ "updateEmbeddedObjectPosition": {
        "objectId": id, "fields": "anchorCell,offsetXPixels,offsetYPixels,widthPixels,heightPixels",
        "newPosition": { "overlayPosition": {
            "anchorCell": { "sheetId": sheet, "rowIndex": at.row as i64, "columnIndex": at.col as i64 },
            "offsetXPixels": dx.round() as i64, "offsetYPixels": dy.round() as i64,
            "widthPixels": w.round() as i64, "heightPixels": h.round() as i64
        }}
    }}))
}

/// В Numbers на одном холсте бывает несколько таблиц. Здесь у каждой свой лист: показываем
/// диаграмму вместе с источником и не пытаемся переносить её координаты обратно в общий холст.
pub(crate) fn numbers(doc: &iwork::Document, tables: &[iwork::TableInfo], sheet: &mut Sheet) {
    let charts = doc.charts();
    if charts.is_empty() {
        return;
    }
    let texts = doc.text_storages();
    let sheets = doc.sheets();
    let mut pages = vec![Vec::new(); tables.len()];
    for c in charts {
        let id = c.identifier.get();
        let key = format!("numbers:{id}");
        let title = texts.iter().find(|t| Some(t.identifier) == c.title).map(|t| t.text.trim().to_owned()).unwrap_or_default();
        let on = sheets.iter().find(|s| s.drawables.contains(&id));
        let table = |name: &str| {
            tables
                .iter()
                .position(|t| t.name == name && on.is_some_and(|s| s.drawables.contains(&t.identifier.get())))
                .or_else(|| tables.iter().position(|t| t.name == name))
        };
        let refs = c.references.as_ref();
        let target = refs
            .and_then(|r| r.data.first()?.table.as_deref())
            .and_then(table)
            .or_else(|| tables.iter().position(|t| on.is_some_and(|s| s.drawables.contains(&t.identifier.get()))))
            .unwrap_or(0);
        let f = c.frame;
        let from = Corner { at: Pos::default(), dx: f.x.max(0.), dy: f.y.max(0.) };
        let extent = Extent::Size(if f.width > 0. && f.height > 0. { [f.width, f.height] } else { USUAL });
        let place = Place { from, extent, stick: Stick::Free };
        let kind = match c.chart_type {
            1 | 2 | 6 | 7 | 12 | 13 | 17 | 18 | 20 | 21 => Some(Kind::Bar),
            3 | 14 => Some(Kind::Line),
            4 | 8 | 15 | 19 => Some(Kind::Area),
            5 | 16 => Some(Kind::Pie),
            9 | 23 => Some(Kind::Scatter),
            22 | 24 => Some(Kind::Bubble),
            25 | 26 => Some(Kind::Doughnut),
            27 => Some(Kind::Radar),
            _ => None,
        };
        let plot = kind.map(|kind| {
            let mut plot = Plot::new(kind);
            plot.flat = matches!(c.chart_type, 2 | 7 | 13 | 18 | 21);
            if matches!(c.chart_type, 6..=8 | 17..=19) {
                plot.stack = Stack::Sum;
            }
            plot.markers = kind == Kind::Scatter;
            let texts = |values: &[String]| Source { cache: values.iter().map(|s| Some(Datum::Text(s.clone()))).collect(), ..Source::default() };
            let live = |r: &iwork::chart::ChartReference| {
                let page = &sheet.pages()[table(r.table.as_deref()?)?];
                let f = r.parts.iter().map(|p| format!("{}!{p}", sheet_ref(&page.name))).collect::<Vec<_>>().join(",");
                areas(&f).map(|_| f)
            };
            let mut cats = texts(c.categories());
            let mut series = c.series().into_iter().enumerate().map(|(idx, s)| {
                let name = texts(s.name.as_slice());
                let f = refs.and_then(|r| r.data.get(idx)).and_then(live);
                let cache = s.values.iter().map(|v| v.number().map(Datum::Num)).collect();
                Series { idx, name, vals: Source { f, cache, ..Source::default() }, ..Series::default() }
            });
            if matches!(kind, Kind::Scatter | Kind::Bubble)
                && let Some(x) = series.next()
            {
                cats = x.vals;
            }
            while let Some(mut s) = series.next() {
                s.cats = cats.clone();
                if kind == Kind::Bubble
                    && let Some(size) = series.next()
                {
                    s.sizes = size.vals;
                }
                plot.series.push(s);
            }
            plot
        });
        let mut chart = make(key, place, plot, title, c.legend_frame.map(|_| Side::Bottom));
        chart.fixed = true;
        pages[target].push(chart);
    }
    for (at, charts) in pages.into_iter().enumerate() {
        sheet.adopt_charts(at, charts);
    }
}
