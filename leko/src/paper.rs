//! Фон листа Numbers. В книге храним одну заливку на все таблицы листа.
//! Изображение берём только из Data/ пакета, без открытия внешних путей.

use std::cell::OnceCell;
use std::rc::Rc;

use iwork::Document;
use iwork::drawable::{Color as Ink, ImageFit};
use iwork::pb::{Message, Value as Pb, decode_nested};
use iwork::style::reference_at;
use rune::image::{ImageLimits, raster_rgba_contain};
use rune::rune_json::{Value, json};
use rune::{Color, El, Pixels, SurfaceFit, el};
use rune_base64::STANDARD;

const MAX_FILL: usize = 64 * 1024;
const MAX_IMAGE: usize = 16 * 1024 * 1024;

pub(crate) struct Paper {
    // Описание iWork оставляем в исходном виде и для локальной копии.
    fill: Vec<u8>,
    paint: Paint,
    dark: OnceCell<bool>,
}

enum Paint {
    Gradient { stops: Vec<(f32, Color)>, axis: Axis },
    Picture { data: Vec<u8>, fit: ImageFit, natural: Option<[f32; 2]>, pixels: OnceCell<Option<Pixels>> },
}

enum Axis {
    Linear(f32),
    Radial { center: [f32; 2], radius: [f32; 2] },
}

fn number(m: &Message, n: u32) -> Option<f32> {
    let Pb::Fixed32(b) = m.get(n)? else { return None };
    let f = f32::from_le_bytes(*b);
    f.is_finite().then_some(f)
}

fn pair(m: &Message, n: u32) -> Option<[f32; 2]> {
    let p = decode_nested(m.bytes(n)?)?;
    Some([number(&p, 1)?, number(&p, 2)?])
}

fn size(m: &Message, n: u32) -> Option<[f32; 2]> {
    pair(m, n).filter(|p| p.iter().all(|x| (0.01..=100_000.0).contains(x)))
}

fn radial(m: &Message) -> Option<Axis> {
    let [x, y] = pair(m, 1)?;
    let [u, v] = pair(m, 2)?;
    let [w, h] = size(m, 3)?;
    let r = (u - x).hypot(v - y);
    let center = [x / w, y / h];
    let radius = [r / w, r / h];
    if center.iter().any(|f| f.abs() > 100.0) || radius.iter().any(|f| !(0.0001..=100.0).contains(f)) { return None; }
    Some(Axis::Radial { center, radius })
}

fn gradient(g: &Message) -> Option<Paint> {
    let axis = match g.varint(1).unwrap_or(0) {
        // В Numbers нулевой угол направлен вправо, в Rune вверх.
        0 => {
            let angle = g.bytes(5).and_then(decode_nested).and_then(|m| number(&m, 2)).unwrap_or(0.0);
            Axis::Linear(std::f32::consts::FRAC_PI_2 - angle)
        }
        1 => g.bytes(6).and_then(decode_nested).as_ref().and_then(radial)
            .unwrap_or(Axis::Radial { center: [0.5; 2], radius: [0.5; 2] }),
        _ => return None,
    };
    let alpha = number(g, 3).unwrap_or(1.0).clamp(0.0, 1.0);
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut stops = Vec::new();
    for value in g.all(2) {
        let Pb::Bytes(raw) = value else { return None };
        let stop = decode_nested(raw)?;
        let c = Ink::decode(&decode_nested(stop.bytes(1)?)?)?;
        let at = number(&stop, 2)?.clamp(0.0, 1.0);
        stops.push((at, Color::srgba_u8(channel(c.red), channel(c.green), channel(c.blue), channel(c.alpha * alpha))));
    }
    if stops.len() < 2 { return None; }
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    // У графического слоя 16 точек. Не теряем дальний конец сложной растяжки.
    if stops.len() > 16 {
        stops = (0..16).map(|i| stops[i * (stops.len() - 1) / 15]).collect();
    }
    Some(Paint::Gradient { stops, axis })
}

impl Paper {
    pub(crate) fn read(doc: &Document, fill: Vec<u8>, remaining: &mut usize) -> Option<Rc<Self>> {
        Self::parse(fill, |id| {
            let file = doc.data_files().into_iter().find(|f| f.identifier == id)?;
            let data = doc.package().get(&file.entry_name()?)?;
            if data.len() > MAX_IMAGE { return None; }
            *remaining = remaining.checked_sub(data.len())?;
            Some(data.to_vec())
        })
    }

    fn parse(fill: Vec<u8>, data: impl FnOnce(u64) -> Option<Vec<u8>>) -> Option<Rc<Self>> {
        if fill.len() > MAX_FILL { return None; }
        let m = decode_nested(&fill)?;
        let paint = if let Some(g) = m.bytes(2) {
            gradient(&decode_nested(g)?)?
        } else {
            let pic = decode_nested(m.bytes(3)?)?;
            let fit = match pic.varint(2).unwrap_or(0) {
                0 => ImageFit::Original,
                1 => ImageFit::Stretch,
                2 => ImageFit::Tile,
                3 => ImageFit::ScaleToFill,
                4 => ImageFit::ScaleToFit,
                _ => return None,
            };
            let data = data(reference_at(&pic, &[6, 1])?)?;
            Paint::Picture { data, fit, natural: size(&pic, 4), pixels: OnceCell::new() }
        };
        Some(Rc::new(Self { fill, paint, dark: OnceCell::new() }))
    }

    pub(crate) fn save(&self) -> Value {
        let data = match &self.paint {
            Paint::Picture { data, .. } => STANDARD.encode(data),
            _ => String::new(),
        };
        json!([STANDARD.encode(&self.fill), data])
    }

    pub(crate) fn load(v: &Value) -> Option<Rc<Self>> {
        let [fill, data] = v.as_array()? else { return None };
        let decode = |v: &Value, max: usize| {
            let text = v.as_str()?;
            if text.len() > max.div_ceil(3) * 4 { return None; }
            STANDARD.decode(text).ok().filter(|bytes| bytes.len() <= max)
        };
        Self::parse(decode(fill, MAX_FILL)?, |_| decode(data, MAX_IMAGE))
    }

    // Контраст сетки и выделения. Явный цвет букв всегда задаёт сама ячейка.
    pub(crate) fn dark(&self) -> bool {
        *self.dark.get_or_init(|| match &self.paint {
            Paint::Gradient { stops, .. } => {
                let light = |c: Color| c.luminance() * c.a + 1.0 - c.a;
                stops.iter().map(|(_, c)| light(*c)).sum::<f32>() / (stops.len() as f32) < 0.20
            }
            Paint::Picture { .. } => self.pixels().and_then(|p| p.with_rgba(|_, _, rgba| {
                let mut total = 0;
                let mut dark = 0;
                for pixel in rgba.as_chunks::<4>().0.iter().step_by((rgba.len() / 1024).max(1)) {
                    let [r, g, b, a] = pixel.map(u32::from);
                    let luma = (299 * r + 587 * g + 114 * b) / 1000;
                    if luma * a + 255 * (255 - a) < 128 * 255 { dark += 1; }
                    total += 1;
                }
                dark * 2 > total
            })).unwrap_or(false),
        })
    }

    fn pixels(&self) -> Option<&Pixels> {
        let Paint::Picture { data, pixels, .. } = &self.paint else { return None };
        // Не декодируем картинки всех листов при открытии или автосохранении.
        pixels.get_or_init(|| {
            let limits = ImageLimits::new().with_max_encoded_bytes(MAX_IMAGE as u64)
                .with_max_source_pixels(32_000_000).with_max_pixels(2048 * 2048);
            let (w, h, rgba) = raster_rgba_contain(data, 2048, 2048, limits).ok()?;
            Some(Pixels::from_rgba(w, h, rgba))
        }).as_ref()
    }

    pub(crate) fn layer(&self, base: El, [w, h]: [f32; 2]) -> El {
        let base = base.fill(Color::WHITE);
        match &self.paint {
            Paint::Gradient { stops, axis } => match *axis {
                Axis::Linear(angle) => base.linear_gradient(angle, stops),
                Axis::Radial { center, radius } => base.radial_gradient(center, [w * radius[0], h * radius[1]], stops),
            },
            Paint::Picture { fit, natural, .. } => {
                let Some(p) = self.pixels() else { return base };
                let (pw, ph) = p.size();
                let [x, y] = natural.unwrap_or([pw as f32, ph as f32]);
                match fit {
                    ImageFit::Original => base.clip_soft(0.0).child(el().size(x, y).absolute((w - x) / 2.0, (h - y) / 2.0).pixels(p)),
                    ImageFit::Stretch => base.pixels_fit(p, SurfaceFit::Stretch),
                    ImageFit::Tile => base.pixels_tile(p, [x, y]),
                    ImageFit::ScaleToFill => base.pixels_fit(p, SurfaceFit::Fill),
                    ImageFit::ScaleToFit => base.pixels_fit(p, SurfaceFit::Fit),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(mode: u64) -> Vec<u8> {
        let mut id = Message::default();
        id.set(1, Pb::Varint(42));
        let mut picture = Message::default();
        picture.set(2, Pb::Varint(mode));
        picture.set(6, Pb::Bytes(id.encode()));
        let mut fill = Message::default();
        fill.set(3, Pb::Bytes(picture.encode()));
        fill.encode()
    }

    #[test]
    fn pictures_round_trip_and_decode_only_when_visible() {
        let bytes = rune::image::encode_png_rgba8(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        for (mode, expected) in [ImageFit::Original, ImageFit::Stretch, ImageFit::Tile, ImageFit::ScaleToFill, ImageFit::ScaleToFit].into_iter().enumerate() {
            let original = Paper::parse(picture(mode as u64), |id| (id == 42).then(|| bytes.clone())).unwrap();
            let back = Paper::load(&original.save()).unwrap();
            let Paint::Picture { pixels, fit, data, .. } = &back.paint else { panic!() };
            assert!(pixels.get().is_none());
            assert_eq!(*fit, expected);
            assert_eq!(*data, bytes);
            let _layer = back.layer(el(), [600.0, 300.0]);
            assert_eq!(pixels.get().unwrap().as_ref().unwrap().size(), (2, 1));
        }
    }

    #[test]
    fn missing_and_broken_media_do_not_prevent_display() {
        assert!(Paper::parse(picture(2), |_| None).is_none());
        assert!(Paper::parse(picture(99), |_| Some(vec![])).is_none());
        let bad = Paper::parse(picture(3), |_| Some(vec![1, 2, 3])).unwrap();
        let _layer = bad.layer(el(), [640.0, 480.0]);
        let Paint::Picture { pixels, .. } = &bad.paint else { panic!() };
        assert!(pixels.get().unwrap().is_none());
    }
}
