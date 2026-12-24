//! Валюты: как пишется знак и по каким подписям валюта узнаётся в файлах.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Currency {
    Usd,
    Eur,
    Gbp,
    Rub,
    Jpy,
    Uah,
    Byn,
    Kzt,
    Gel,
    Amd,
    Azn,
    Try,
    Inr,
    Krw,
    Ils,
    Vnd,
    Thb,
    Brl,
    Chf,
    Pln,
    Czk,
    Krone,
}

struct Info {
    /// Имя в файлах приложения.
    id: &'static str,
    name: &'static str,
    sign: &'static str,
    /// Знак стоит после числа, через пробел.
    after: bool,
    /// Подписи вместо знака, строчными буквами.
    words: &'static [&'static str],
}

const fn info(id: &'static str, name: &'static str, sign: &'static str, after: bool, words: &'static [&'static str]) -> Info {
    Info { id, name, sign, after, words }
}

impl Currency {
    pub const ALL: [Self; 22] = [
        Self::Usd,
        Self::Eur,
        Self::Gbp,
        Self::Rub,
        Self::Jpy,
        Self::Uah,
        Self::Byn,
        Self::Kzt,
        Self::Gel,
        Self::Amd,
        Self::Azn,
        Self::Try,
        Self::Inr,
        Self::Krw,
        Self::Ils,
        Self::Vnd,
        Self::Thb,
        Self::Brl,
        Self::Chf,
        Self::Pln,
        Self::Czk,
        Self::Krone,
    ];

    const fn info(self) -> Info {
        match self {
            Self::Usd => info("usd", "Dollar", "$", false, &["usd"]),
            Self::Eur => info("eur", "Euro", "€", false, &["eur", "euro"]),
            Self::Gbp => info("gbp", "Pound", "£", false, &["gbp"]),
            Self::Rub => info("rub", "Ruble", "₽", true, &["rub", "rur", "р", "руб", "рубль", "рубля", "рублей"]),
            // Один знак на две валюты, в файлах они тоже неразличимы.
            Self::Jpy => info("jpy", "Yen, Yuan", "¥", false, &["jpy", "cny", "rmb"]),
            Self::Uah => info("uah", "Hryvnia", "₴", true, &["uah", "грн"]),
            Self::Byn => info("byn", "Belarusian Ruble", "Br", true, &["byn", "br"]),
            Self::Kzt => info("kzt", "Tenge", "₸", true, &["kzt", "тг", "тнг"]),
            Self::Gel => info("gel", "Lari", "₾", true, &["gel"]),
            Self::Amd => info("amd", "Dram", "֏", true, &["amd"]),
            Self::Azn => info("azn", "Manat", "₼", true, &["azn"]),
            Self::Try => info("try", "Lira", "₺", false, &["try", "tl"]),
            Self::Inr => info("inr", "Rupee", "₹", false, &["inr"]),
            Self::Krw => info("krw", "Won", "₩", false, &["krw"]),
            Self::Ils => info("ils", "Shekel", "₪", false, &["ils"]),
            Self::Vnd => info("vnd", "Dong", "₫", true, &["vnd"]),
            Self::Thb => info("thb", "Baht", "฿", false, &["thb"]),
            Self::Brl => info("brl", "Real", "R$", false, &["brl"]),
            Self::Chf => info("chf", "Swiss Franc", "CHF", true, &["chf"]),
            Self::Pln => info("pln", "Zloty", "zł", true, &["pln", "zł"]),
            Self::Czk => info("czk", "Koruna", "Kč", true, &["czk", "kč"]),
            Self::Krone => info("krone", "Krone", "kr", true, &["kr", "sek", "nok", "dkk"]),
        }
    }

    pub fn id(self) -> &'static str {
        self.info().id
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    pub fn name(self) -> &'static str {
        self.info().name
    }

    pub fn sign(self) -> &'static str {
        self.info().sign
    }

    /// Что печатается перед числом и после него.
    pub fn around(self) -> (&'static str, String) {
        let i = self.info();
        // По-русски знак любой валюты стоит после числа.
        if i.after || shelf::lang::is_russian() { ("", format!("\u{A0}{}", i.sign)) } else { (i.sign, String::new()) }
    }

    /// Числовой формат для Excel и Google.
    pub fn code(self) -> String {
        let i = self.info();
        if i.after { format!("#,##0.00\" {}\"", i.sign) } else { format!("\"{}\"#,##0.00", i.sign) }
    }

    /// Валюта по подписи из числового формата: `₽`, `руб.`, `US$`, `EUR`.
    pub fn from_label(label: &str) -> Option<Self> {
        let l = label.trim().to_lowercase();
        // «US$» это доллар, а «HK$» или «R$» уже другие валюты.
        if l.trim_start_matches("us").starts_with('$') {
            return Some(Self::Usd);
        }
        if l.starts_with("r$") {
            return Some(Self::Brl);
        }
        let end = l.find(|c: char| !c.is_alphabetic()).unwrap_or(l.len());
        Self::ALL.into_iter().find(|c| {
            let i = c.info();
            i.words.contains(&&l[..end]) || !i.sign.is_ascii() && l.contains(&i.sign.to_lowercase())
        })
    }

    /// Похоже ли на валюту, которой в списке нет: её знак пропадёт, и об этом надо сказать.
    pub fn is_foreign(label: &str) -> bool {
        label.contains(|c: char| c == '$' || ('\u{20A0}'..='\u{20CF}').contains(&c))
    }

    /// Отделяет знак от введённой суммы: `$5`, `5 ₽`, `₽5`.
    pub fn strip(s: &str) -> Option<(&str, Self)> {
        let edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit() || c == '.');
        Self::ALL.into_iter().find_map(|c| {
            let before = s.strip_prefix(c.sign()).map(str::trim_start).filter(|r| edge(r.chars().next()));
            let after = || s.strip_suffix(c.sign()).map(str::trim_end).filter(|r| edge(r.chars().last()));
            Some((before.or_else(after)?, c))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_currency_is_known_by_its_own_names() {
        for c in Currency::ALL {
            assert_eq!(Currency::from_id(c.id()), Some(c));
            assert_eq!(Currency::from_label(c.sign()), Some(c), "{}", c.sign());
            assert_eq!(Currency::from_label(&c.id().to_uppercase()), Some(c).filter(|c| *c != Currency::Krone));
            for text in [format!("{}5", c.sign()), format!("5 {}", c.sign()), format!("5\u{A0}{}", c.sign())] {
                assert_eq!(Currency::strip(&text), Some(("5", c)), "{text}");
            }
        }
        for (label, want) in [
            ("руб.", Some(Currency::Rub)),
            (" ₽/мес", Some(Currency::Rub)),
            ("US$", Some(Currency::Usd)),
            ("HK$", None),
            ("pcs", None),
            ("кг", None),
            ("", None),
        ] {
            assert_eq!(Currency::from_label(label), want, "{label}");
        }
        assert!(Currency::is_foreign("HK$") && Currency::is_foreign("₦") && !Currency::is_foreign("pcs"));
    }
}
