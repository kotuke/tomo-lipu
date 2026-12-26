//! Список функций: имя, русское имя, аргументы, вычисление и то, как функция записана в файлах.

use std::ops::RangeInclusive;
use std::sync::OnceLock;

use super::*;
use crate::formula::map_words;

/// Как вычисляется функция.
#[derive(Clone, Copy)]
pub(super) enum Run {
    /// Каждый аргумент это одно значение.
    Each(for<'a, 'b> fn(&'b Cx<'a>, &'b [Value]) -> Res),
    /// Среди аргументов есть диапазоны.
    Wide(for<'a, 'b> fn(&'b Cx<'a>, &'b [Val]) -> Res<Val>),
    /// Нужны не все аргументы: `IF`, `CHOOSE`.
    Lazy,
}

pub struct Function {
    pub name: &'static str,
    /// Имя в русском Excel.
    pub russian: &'static str,
    pub arity: RangeInclusive<usize>,
    /// Виды аргументов: `v` одно значение, `e` одно значение или ошибка, `r` диапазон, `a` диапазон или
    /// ошибка, `f` ссылка, содержимое которой не нужно. После двоеточия стоят те, что повторяются, а без
    /// него повторяется последний.
    classes: &'static [u8],
    pub(super) run: Run,
    pub args: &'static [&'static str],
    pub about: &'static str,
    /// Номер в старых файлах Excel.
    pub number: Option<u16>,
    /// Появилась после 2007 года: в файле Excel перед именем стоит `_xlfn.`.
    newer: bool,
}

impl Function {
    pub(crate) fn takes(&self, n: usize) -> bool {
        self.arity.contains(&n)
            && match self.name {
                "COUNTIFS" | "IFS" => n.is_multiple_of(2),
                "SUMIFS" | "AVERAGEIFS" | "MINIFS" | "MAXIFS" => !n.is_multiple_of(2),
                _ => true,
            }
    }

    /// Аргументу нужна сама ссылка, а не то, что по ней лежит.
    pub fn wants_place(&self, i: usize) -> bool {
        self.class(i) == b'f'
    }

    /// Аргумент это диапазон или массив.
    pub fn is_wide(&self, i: usize) -> bool {
        matches!(self.class(i), b'r' | b'a' | b'f') && !matches!(self.run, Run::Lazy)
    }

    pub(super) fn class(&self, i: usize) -> u8 {
        let mark = self.classes.iter().position(|c| *c == b':');
        let (head, tail) = match mark {
            Some(at) => (&self.classes[..at], &self.classes[at + 1..]),
            None => (self.classes, &self.classes[self.classes.len().saturating_sub(1)..]),
        };
        match head.get(i) {
            Some(c) => *c,
            None if tail.is_empty() => b'v',
            None => tail[(i - head.len()) % tail.len()],
        }
    }
}

#[allow(clippy::too_many_arguments)]
const fn f(
    name: &'static str,
    russian: &'static str,
    arity: RangeInclusive<usize>,
    classes: &'static [u8],
    run: Run,
    args: &'static [&'static str],
    about: &'static str,
    number: Option<u16>,
    newer: bool,
) -> Function {
    Function { name, russian, arity, classes, run, args, about, number, newer }
}

/// Все функции. В таком же порядке их предлагает подсказка.
#[rustfmt::skip]
pub static ALL: [Function; 200] = [
    f("SUM", "СУММ", 1..=255, b"r", Run::Wide(stat::sum), &["number", "…"], "Adds numbers", Some(4), false),
    f("AVERAGE", "СРЗНАЧ", 1..=255, b"r", Run::Wide(stat::average), &["number", "…"], "The mean of numbers", Some(5), false),
    f("COUNT", "СЧЁТ", 1..=255, b"a", Run::Wide(stat::count), &["value", "…"], "How many cells hold numbers", Some(0), false),
    f("COUNTA", "СЧЁТЗ", 1..=255, b"a", Run::Wide(stat::counta), &["value", "…"], "How many cells are filled", Some(169), false),
    f("COUNTBLANK", "СЧИТАТЬПУСТОТЫ", 1..=1, b"r", Run::Wide(stat::countblank), &["range"], "How many cells are empty", Some(347), false),
    f("MIN", "МИН", 1..=255, b"r", Run::Wide(stat::min), &["number", "…"], "The smallest number", Some(6), false),
    f("MAX", "МАКС", 1..=255, b"r", Run::Wide(stat::max), &["number", "…"], "The largest number", Some(7), false),
    f("SUMIF", "СУММЕСЛИ", 2..=3, b"rvr", Run::Wide(criteria::sumif), &["range", "criterion", "sum_range"], "Adds the cells that match", Some(345), false),
    f("SUMIFS", "СУММЕСЛИМН", 3..=255, b"r:rv", Run::Wide(criteria::sumifs), &["sum_range", "range", "criterion", "…"], "Adds the cells that match every criterion", Some(482), false),
    f("COUNTIF", "СЧЁТЕСЛИ", 2..=2, b"rv", Run::Wide(criteria::countif), &["range", "criterion"], "How many cells match", Some(346), false),
    f("COUNTIFS", "СЧЁТЕСЛИМН", 2..=254, b":rv", Run::Wide(criteria::countif), &["range", "criterion", "…"], "How many rows match every criterion", Some(481), false),
    f("AVERAGEIF", "СРЗНАЧЕСЛИ", 2..=3, b"rvr", Run::Wide(criteria::averageif), &["range", "criterion", "average_range"], "The mean of the cells that match", Some(483), false),
    f("AVERAGEIFS", "СРЗНАЧЕСЛИМН", 3..=255, b"r:rv", Run::Wide(criteria::averageifs), &["average_range", "range", "criterion", "…"], "The mean of the cells that match every criterion", Some(484), false),
    f("MINIFS", "МИНЕСЛИ", 3..=255, b"r:rv", Run::Wide(criteria::minifs), &["min_range", "range", "criterion", "…"], "The smallest of the cells that match", None, true),
    f("MAXIFS", "МАКСЕСЛИ", 3..=255, b"r:rv", Run::Wide(criteria::maxifs), &["max_range", "range", "criterion", "…"], "The largest of the cells that match", None, true),
    f("SUMPRODUCT", "СУММПРОИЗВ", 1..=255, b"r", Run::Wide(stat::sumproduct), &["array", "…"], "Multiplies row by row and adds up", Some(228), false),
    f("SUBTOTAL", "ПРОМЕЖУТОЧНЫЕ.ИТОГИ", 2..=255, b"v:r", Run::Wide(stat::subtotal), &["function_number", "range", "…"], "A total that skips other subtotals", Some(344), false),
    f("AGGREGATE", "АГРЕГАТ", 3..=255, b"vv:a", Run::Wide(stat::aggregate), &["function_number", "options", "range", "…"], "A total that can skip errors", None, true),
    f("IF", "ЕСЛИ", 2..=3, b"v", Run::Lazy, &["test", "then", "otherwise"], "One value or another", Some(1), false),
    f("IFS", "ЕСЛИМН", 2..=254, b"v", Run::Lazy, &["test", "value", "…"], "The value of the first test that is true", None, true),
    f("IFERROR", "ЕСЛИОШИБКА", 2..=2, b"v", Run::Lazy, &["value", "if_error"], "Replaces any error", Some(480), false),
    f("IFNA", "ЕСНД", 2..=2, b"v", Run::Lazy, &["value", "if_missing"], "Replaces #N/A", None, true),
    f("SWITCH", "ПЕРЕКЛЮЧ", 3..=255, b"v", Run::Lazy, &["value", "case", "result", "…", "otherwise"], "The result for a matching case", None, true),
    f("CHOOSE", "ВЫБОР", 2..=255, b"v", Run::Lazy, &["number", "value", "…"], "Picks a value by its number", Some(100), false),
    f("AND", "И", 1..=255, b"r", Run::Wide(math::and), &["test", "…"], "TRUE if every test is true", Some(36), false),
    f("OR", "ИЛИ", 1..=255, b"r", Run::Wide(math::or), &["test", "…"], "TRUE if any test is true", Some(37), false),
    f("XOR", "ИСКЛИЛИ", 1..=255, b"r", Run::Wide(math::xor), &["test", "…"], "TRUE if an odd number of tests are true", None, true),
    f("NOT", "НЕ", 1..=1, b"v", Run::Each(math::not), &["test"], "The opposite", Some(38), false),
    f("TRUE", "ИСТИНА", 0..=0, b"", Run::Each(math::yes), &[], "TRUE", Some(34), false),
    f("FALSE", "ЛОЖЬ", 0..=0, b"", Run::Each(math::no), &[], "FALSE", Some(35), false),
    f("VLOOKUP", "ВПР", 3..=4, b"vrvv", Run::Wide(lookup::vlookup), &["value", "table", "column", "approximate"], "Finds a row by its first column", Some(102), false),
    f("HLOOKUP", "ГПР", 3..=4, b"vrvv", Run::Wide(lookup::hlookup), &["value", "table", "row", "approximate"], "Finds a column by its first row", Some(101), false),
    f("XLOOKUP", "ПРОСМОТРX", 3..=6, b"vrrevv", Run::Wide(lookup::xlookup), &["value", "search_range", "result_range", "if_missing", "match", "order"], "Finds a value and returns another from the same row", None, true),
    f("LOOKUP", "ПРОСМОТР", 2..=3, b"vrr", Run::Wide(lookup::lookup), &["value", "sorted_range", "result_range"], "Finds the nearest value in sorted cells", Some(28), false),
    f("INDEX", "ИНДЕКС", 2..=4, b"avvv", Run::Wide(lookup::index_of), &["range", "row", "column"], "The cell at a row and column", Some(29), false),
    f("MATCH", "ПОИСКПОЗ", 2..=3, b"vrv", Run::Wide(lookup::matching), &["value", "range", "match"], "The position of a value", Some(64), false),
    f("XMATCH", "ПОИСКПОЗX", 2..=4, b"vrvv", Run::Wide(lookup::xmatch), &["value", "range", "match", "order"], "The position of a value", None, true),
    f("OFFSET", "СМЕЩ", 3..=5, b"fvvvv", Run::Wide(lookup::offset), &["cell", "rows", "columns", "height", "width"], "A range at a distance from a cell", Some(78), false),
    f("INDIRECT", "ДВССЫЛ", 1..=2, b"v", Run::Wide(lookup::indirect), &["text", "a1"], "The cell a text points to", Some(148), false),
    f("ROW", "СТРОКА", 0..=1, b"f", Run::Wide(lookup::row), &["cell"], "The row number", Some(8), false),
    f("COLUMN", "СТОЛБЕЦ", 0..=1, b"f", Run::Wide(lookup::column), &["cell"], "The column number", Some(9), false),
    f("ROWS", "ЧСТРОК", 1..=1, b"f", Run::Wide(lookup::rows), &["range"], "How many rows", Some(76), false),
    f("COLUMNS", "ЧИСЛСТОЛБ", 1..=1, b"f", Run::Wide(lookup::columns), &["range"], "How many columns", Some(77), false),
    f("ADDRESS", "АДРЕС", 2..=5, b"v", Run::Each(lookup::address), &["row", "column", "kind", "a1", "sheet"], "A cell address as text", Some(219), false),
    f("HYPERLINK", "ГИПЕРССЫЛКА", 1..=2, b"v", Run::Each(lookup::hyperlink), &["address", "label"], "The label of a link", Some(359), false),
    f("TODAY", "СЕГОДНЯ", 0..=0, b"", Run::Each(date::today), &[], "Today’s date", Some(221), false),
    f("NOW", "ТДАТА", 0..=0, b"", Run::Each(date::now), &[], "The date and time now", Some(74), false),
    f("DATE", "ДАТА", 3..=3, b"v", Run::Each(date::date), &["year", "month", "day"], "A date from its parts", Some(65), false),
    f("YEAR", "ГОД", 1..=1, b"v", Run::Each(date::year), &["date"], "The year", Some(69), false),
    f("MONTH", "МЕСЯЦ", 1..=1, b"v", Run::Each(date::month_of), &["date"], "The month, 1 to 12", Some(68), false),
    f("DAY", "ДЕНЬ", 1..=1, b"v", Run::Each(date::day), &["date"], "The day of the month", Some(67), false),
    f("WEEKDAY", "ДЕНЬНЕД", 1..=2, b"v", Run::Each(date::weekday), &["date", "kind"], "The day of the week as a number", Some(70), false),
    f("WEEKNUM", "НОМНЕДЕЛИ", 1..=2, b"v", Run::Each(date::weeknum), &["date", "kind"], "The week of the year", None, false),
    f("ISOWEEKNUM", "НОМНЕДЕЛИ.ISO", 1..=1, b"v", Run::Each(date::isoweeknum), &["date"], "The week of the year, from Monday", None, true),
    f("EDATE", "ДАТАМЕС", 2..=2, b"v", Run::Each(date::edate), &["date", "months"], "The same day some months later", None, false),
    f("EOMONTH", "КОНМЕСЯЦА", 2..=2, b"v", Run::Each(date::eomonth), &["date", "months"], "The last day of a month", None, false),
    f("DATEDIF", "РАЗНДАТ", 3..=3, b"v", Run::Each(date::datedif), &["start", "end", "unit"], "Whole years, months or days between dates", Some(351), false),
    f("DAYS", "ДНИ", 2..=2, b"v", Run::Each(date::days), &["end", "start"], "Days between dates", None, true),
    f("DAYS360", "ДНЕЙ360", 2..=3, b"v", Run::Each(date::days360), &["start", "end", "european"], "Days between dates, 30 in a month", Some(220), false),
    f("YEARFRAC", "ДОЛЯГОДА", 2..=3, b"v", Run::Each(date::yearfrac), &["start", "end", "basis"], "Years between dates", None, false),
    f("NETWORKDAYS", "ЧИСТРАБДНИ", 2..=3, b"vvr", Run::Wide(date::networkdays), &["start", "end", "holidays"], "Working days between dates", None, false),
    f("NETWORKDAYS.INTL", "ЧИСТРАБДНИ.МЕЖД", 2..=4, b"vvvr", Run::Wide(date::networkdays_intl), &["start", "end", "weekend", "holidays"], "Working days with your own weekend", None, true),
    f("WORKDAY", "РАБДЕНЬ", 2..=3, b"vvr", Run::Wide(date::workday), &["start", "days", "holidays"], "A date some working days later", None, false),
    f("WORKDAY.INTL", "РАБДЕНЬ.МЕЖД", 2..=4, b"vvvr", Run::Wide(date::workday_intl), &["start", "days", "weekend", "holidays"], "A working day with your own weekend", None, true),
    f("DATEVALUE", "ДАТАЗНАЧ", 1..=1, b"v", Run::Each(date::datevalue), &["text"], "The date written in a text", Some(140), false),
    f("TIMEVALUE", "ВРЕМЗНАЧ", 1..=1, b"v", Run::Each(date::timevalue), &["text"], "The time written in a text", Some(141), false),
    f("TIME", "ВРЕМЯ", 3..=3, b"v", Run::Each(date::time), &["hour", "minute", "second"], "A time as a part of a day", Some(66), false),
    f("HOUR", "ЧАС", 1..=1, b"v", Run::Each(date::hour), &["time"], "The hour", Some(71), false),
    f("MINUTE", "МИНУТЫ", 1..=1, b"v", Run::Each(date::minute), &["time"], "The minute", Some(72), false),
    f("SECOND", "СЕКУНДЫ", 1..=1, b"v", Run::Each(date::second), &["time"], "The second", Some(73), false),
    f("LEFT", "ЛЕВСИМВ", 1..=2, b"v", Run::Each(text::left), &["text", "count"], "The first characters", Some(115), false),
    f("RIGHT", "ПРАВСИМВ", 1..=2, b"v", Run::Each(text::right), &["text", "count"], "The last characters", Some(116), false),
    f("MID", "ПСТР", 3..=3, b"v", Run::Each(text::mid), &["text", "start", "count"], "Characters from the middle", Some(31), false),
    f("LEN", "ДЛСТР", 1..=1, b"v", Run::Each(text::len), &["text"], "How many characters", Some(32), false),
    f("TRIM", "СЖПРОБЕЛЫ", 1..=1, b"v", Run::Each(text::trim), &["text"], "Removes extra spaces", Some(118), false),
    f("CLEAN", "ПЕЧСИМВ", 1..=1, b"v", Run::Each(text::clean), &["text"], "Removes unprintable characters", Some(162), false),
    f("UPPER", "ПРОПИСН", 1..=1, b"v", Run::Each(text::upper), &["text"], "All capitals", Some(113), false),
    f("LOWER", "СТРОЧН", 1..=1, b"v", Run::Each(text::lower), &["text"], "All small letters", Some(112), false),
    f("PROPER", "ПРОПНАЧ", 1..=1, b"v", Run::Each(text::proper), &["text"], "Capitalizes every word", Some(114), false),
    f("CONCATENATE", "СЦЕПИТЬ", 1..=255, b"v", Run::Each(text::concatenate), &["text", "…"], "Joins texts", Some(336), false),
    f("CONCAT", "СЦЕП", 1..=255, b"r", Run::Wide(text::concat), &["text", "…"], "Joins texts and ranges", None, true),
    f("TEXTJOIN", "ОБЪЕДИНИТЬ", 3..=254, b"rv:r", Run::Wide(text::textjoin), &["separator", "skip_empty", "text", "…"], "Joins texts with a separator", None, true),
    f("SUBSTITUTE", "ПОДСТАВИТЬ", 3..=4, b"v", Run::Each(text::substitute), &["text", "old", "new", "which"], "Replaces one text with another", Some(120), false),
    f("REPLACE", "ЗАМЕНИТЬ", 4..=4, b"v", Run::Each(text::replace), &["text", "start", "count", "new"], "Replaces characters by position", Some(119), false),
    f("FIND", "НАЙТИ", 2..=3, b"v", Run::Each(text::find), &["text", "within", "start"], "Where a text begins, case matters", Some(124), false),
    f("SEARCH", "ПОИСК", 2..=3, b"v", Run::Each(text::search), &["text", "within", "start"], "Where a text begins, with * and ?", Some(82), false),
    f("TEXT", "ТЕКСТ", 2..=2, b"v", Run::Each(text::text), &["value", "format"], "A number written in a format", Some(48), false),
    f("VALUE", "ЗНАЧЕН", 1..=1, b"v", Run::Each(text::value), &["text"], "The number written in a text", Some(33), false),
    f("NUMBERVALUE", "ЧЗНАЧ", 1..=3, b"v", Run::Each(text::numbervalue), &["text", "decimal", "group"], "A number with your own separators", None, true),
    f("REPT", "ПОВТОР", 2..=2, b"v", Run::Each(text::rept), &["text", "count"], "Repeats a text", Some(30), false),
    f("EXACT", "СОВПАД", 2..=2, b"v", Run::Each(text::exact), &["text", "text"], "TRUE if texts are the same", Some(117), false),
    f("CHAR", "СИМВОЛ", 1..=1, b"v", Run::Each(text::char_of), &["code"], "The character with a code", Some(111), false),
    f("CODE", "КОДСИМВ", 1..=1, b"v", Run::Each(text::code), &["text"], "The code of the first character", Some(121), false),
    f("UNICHAR", "ЮНИСИМВ", 1..=1, b"v", Run::Each(text::unichar), &["code"], "The Unicode character with a code", None, true),
    f("UNICODE", "UNICODE", 1..=1, b"v", Run::Each(text::unicode), &["text"], "The Unicode code of the first character", None, true),
    f("FIXED", "ФИКСИРОВАННЫЙ", 1..=3, b"v", Run::Each(text::fixed), &["number", "decimals", "no_commas"], "A rounded number as text", Some(14), false),
    f("DOLLAR", "РУБЛЬ", 1..=2, b"v", Run::Each(text::dollar), &["number", "decimals"], "An amount in dollars as text", Some(13), false),
    f("T", "Т", 1..=1, b"a", Run::Wide(math::t), &["value"], "The text, or nothing", Some(130), false),
    f("ROUND", "ОКРУГЛ", 1..=2, b"v", Run::Each(math::round), &["number", "digits"], "Rounds to some digits", Some(27), false),
    f("ROUNDUP", "ОКРУГЛВВЕРХ", 2..=2, b"v", Run::Each(math::roundup), &["number", "digits"], "Rounds away from zero", Some(212), false),
    f("ROUNDDOWN", "ОКРУГЛВНИЗ", 2..=2, b"v", Run::Each(math::rounddown), &["number", "digits"], "Rounds toward zero", Some(213), false),
    f("INT", "ЦЕЛОЕ", 1..=1, b"v", Run::Each(math::int), &["number"], "Rounds down to a whole number", Some(25), false),
    f("TRUNC", "ОТБР", 1..=2, b"v", Run::Each(math::rounddown), &["number", "digits"], "Drops the fraction", Some(197), false),
    f("CEILING", "ОКРВВЕРХ", 2..=2, b"v", Run::Each(math::ceiling), &["number", "step"], "Rounds up to a multiple", Some(288), false),
    f("FLOOR", "ОКРВНИЗ", 2..=2, b"v", Run::Each(math::floor), &["number", "step"], "Rounds down to a multiple", Some(285), false),
    f("CEILING.MATH", "ОКРВВЕРХ.МАТ", 1..=3, b"v", Run::Each(math::ceiling_math), &["number", "step", "mode"], "Rounds up to a multiple", None, true),
    f("FLOOR.MATH", "ОКРВНИЗ.МАТ", 1..=3, b"v", Run::Each(math::floor_math), &["number", "step", "mode"], "Rounds down to a multiple", None, true),
    f("MROUND", "ОКРУГЛТ", 2..=2, b"v", Run::Each(math::mround), &["number", "step"], "Rounds to the nearest multiple", None, false),
    f("EVEN", "ЧЁТН", 1..=1, b"v", Run::Each(math::even), &["number"], "Rounds up to an even number", Some(279), false),
    f("ODD", "НЕЧЁТ", 1..=1, b"v", Run::Each(math::odd), &["number"], "Rounds up to an odd number", Some(298), false),
    f("MOD", "ОСТАТ", 2..=2, b"v", Run::Each(math::modulo), &["number", "divisor"], "The remainder", Some(39), false),
    f("QUOTIENT", "ЧАСТНОЕ", 2..=2, b"v", Run::Each(math::quotient), &["number", "divisor"], "The whole part of a division", None, false),
    f("ABS", "ABS", 1..=1, b"v", Run::Each(math::abs), &["number"], "The number without its sign", Some(24), false),
    f("SIGN", "ЗНАК", 1..=1, b"v", Run::Each(math::sign), &["number"], "1, 0 or -1", Some(26), false),
    f("POWER", "СТЕПЕНЬ", 2..=2, b"v", Run::Each(math::pow), &["number", "power"], "Raises to a power", Some(337), false),
    f("SQRT", "КОРЕНЬ", 1..=1, b"v", Run::Each(math::sqrt), &["number"], "The square root", Some(20), false),
    f("EXP", "EXP", 1..=1, b"v", Run::Each(math::exp), &["number"], "e to a power", Some(21), false),
    f("LN", "LN", 1..=1, b"v", Run::Each(math::ln), &["number"], "The natural logarithm", Some(22), false),
    f("LOG", "LOG", 1..=2, b"v", Run::Each(math::log), &["number", "base"], "The logarithm", Some(109), false),
    f("LOG10", "LOG10", 1..=1, b"v", Run::Each(math::log10), &["number"], "The logarithm to base 10", Some(23), false),
    f("PI", "ПИ", 0..=0, b"", Run::Each(math::pi), &[], "3.14159…", Some(19), false),
    f("PRODUCT", "ПРОИЗВЕД", 1..=255, b"r", Run::Wide(stat::product), &["number", "…"], "Multiplies numbers", Some(183), false),
    f("SUMSQ", "СУММКВ", 1..=255, b"r", Run::Wide(stat::sumsq), &["number", "…"], "Adds squares", Some(321), false),
    f("FACT", "ФАКТР", 1..=1, b"v", Run::Each(math::fact), &["number"], "The factorial", Some(184), false),
    f("COMBIN", "ЧИСЛКОМБ", 2..=2, b"v", Run::Each(math::combin), &["number", "chosen"], "How many combinations", Some(276), false),
    f("GCD", "НОД", 1..=255, b"r", Run::Wide(math::gcd), &["number", "…"], "The greatest common divisor", None, false),
    f("LCM", "НОК", 1..=255, b"r", Run::Wide(math::lcm), &["number", "…"], "The least common multiple", None, false),
    f("RAND", "СЛЧИС", 0..=0, b"", Run::Each(math::rand), &[], "A random number from 0 to 1", Some(63), false),
    f("RANDBETWEEN", "СЛУЧМЕЖДУ", 2..=2, b"v", Run::Each(math::randbetween), &["from", "to"], "A random whole number", None, false),
    f("SIN", "SIN", 1..=1, b"v", Run::Each(math::sin), &["angle"], "The sine", Some(15), false),
    f("COS", "COS", 1..=1, b"v", Run::Each(math::cos), &["angle"], "The cosine", Some(16), false),
    f("TAN", "TAN", 1..=1, b"v", Run::Each(math::tan), &["angle"], "The tangent", Some(17), false),
    f("ASIN", "ASIN", 1..=1, b"v", Run::Each(math::asin), &["number"], "The arcsine", Some(98), false),
    f("ACOS", "ACOS", 1..=1, b"v", Run::Each(math::acos), &["number"], "The arccosine", Some(99), false),
    f("ATAN", "ATAN", 1..=1, b"v", Run::Each(math::atan), &["number"], "The arctangent", Some(18), false),
    f("ATAN2", "ATAN2", 2..=2, b"v", Run::Each(math::atan2), &["x", "y"], "The angle to a point", Some(97), false),
    f("SINH", "SINH", 1..=1, b"v", Run::Each(math::sinh), &["number"], "The hyperbolic sine", Some(229), false),
    f("COSH", "COSH", 1..=1, b"v", Run::Each(math::cosh), &["number"], "The hyperbolic cosine", Some(230), false),
    f("TANH", "TANH", 1..=1, b"v", Run::Each(math::tanh), &["number"], "The hyperbolic tangent", Some(231), false),
    f("DEGREES", "ГРАДУСЫ", 1..=1, b"v", Run::Each(math::degrees), &["angle"], "Radians to degrees", Some(343), false),
    f("RADIANS", "РАДИАНЫ", 1..=1, b"v", Run::Each(math::radians), &["angle"], "Degrees to radians", Some(342), false),
    f("MEDIAN", "МЕДИАНА", 1..=255, b"r", Run::Wide(stat::median), &["number", "…"], "The middle number", Some(227), false),
    f("MODE", "МОДА", 1..=255, b"r", Run::Wide(stat::mode), &["number", "…"], "The most frequent number", Some(330), false),
    f("MODE.SNGL", "МОДА.ОДН", 1..=255, b"r", Run::Wide(stat::mode), &["number", "…"], "The most frequent number", None, true),
    f("LARGE", "НАИБОЛЬШИЙ", 2..=2, b"rv", Run::Wide(stat::large), &["range", "place"], "The largest number by place", Some(325), false),
    f("SMALL", "НАИМЕНЬШИЙ", 2..=2, b"rv", Run::Wide(stat::small), &["range", "place"], "The smallest number by place", Some(326), false),
    f("RANK", "РАНГ", 2..=3, b"vrv", Run::Wide(stat::rank), &["number", "range", "ascending"], "The place of a number", Some(216), false),
    f("RANK.EQ", "РАНГ.РВ", 2..=3, b"vrv", Run::Wide(stat::rank), &["number", "range", "ascending"], "The place of a number", None, true),
    f("RANK.AVG", "РАНГ.СР", 2..=3, b"vrv", Run::Wide(stat::rank_avg), &["number", "range", "ascending"], "The place of a number, shared by equals", None, true),
    f("STDEV", "СТАНДОТКЛОН", 1..=255, b"r", Run::Wide(stat::stdev), &["number", "…"], "The standard deviation of a sample", Some(12), false),
    f("STDEV.S", "СТАНДОТКЛОН.В", 1..=255, b"r", Run::Wide(stat::stdev), &["number", "…"], "The standard deviation of a sample", None, true),
    f("STDEVP", "СТАНДОТКЛОНП", 1..=255, b"r", Run::Wide(stat::stdevp), &["number", "…"], "The standard deviation of everything", Some(193), false),
    f("STDEV.P", "СТАНДОТКЛОН.Г", 1..=255, b"r", Run::Wide(stat::stdevp), &["number", "…"], "The standard deviation of everything", None, true),
    f("VAR", "ДИСП", 1..=255, b"r", Run::Wide(stat::var), &["number", "…"], "The variance of a sample", Some(46), false),
    f("VAR.S", "ДИСП.В", 1..=255, b"r", Run::Wide(stat::var), &["number", "…"], "The variance of a sample", None, true),
    f("VARP", "ДИСПР", 1..=255, b"r", Run::Wide(stat::varp), &["number", "…"], "The variance of everything", Some(194), false),
    f("VAR.P", "ДИСП.Г", 1..=255, b"r", Run::Wide(stat::varp), &["number", "…"], "The variance of everything", None, true),
    f("PERCENTILE", "ПЕРСЕНТИЛЬ", 2..=2, b"rv", Run::Wide(stat::percentile), &["range", "part"], "The value below which a part lies", Some(328), false),
    f("PERCENTILE.INC", "ПРОЦЕНТИЛЬ.ВКЛ", 2..=2, b"rv", Run::Wide(stat::percentile), &["range", "part"], "The value below which a part lies", None, true),
    f("PERCENTILE.EXC", "ПРОЦЕНТИЛЬ.ИСКЛ", 2..=2, b"rv", Run::Wide(stat::percentile_exc), &["range", "part"], "The same without the ends", None, true),
    f("QUARTILE", "КВАРТИЛЬ", 2..=2, b"rv", Run::Wide(stat::quartile), &["range", "quarter"], "The value at a quarter", Some(327), false),
    f("QUARTILE.INC", "КВАРТИЛЬ.ВКЛ", 2..=2, b"rv", Run::Wide(stat::quartile), &["range", "quarter"], "The value at a quarter", None, true),
    f("QUARTILE.EXC", "КВАРТИЛЬ.ИСКЛ", 2..=2, b"rv", Run::Wide(stat::quartile_exc), &["range", "quarter"], "The same without the ends", None, true),
    f("AVERAGEA", "СРЗНАЧА", 1..=255, b"r", Run::Wide(stat::averagea), &["value", "…"], "The mean, with text as 0", Some(361), false),
    f("MINA", "МИНА", 1..=255, b"r", Run::Wide(stat::mina), &["value", "…"], "The smallest value, with text as 0", Some(363), false),
    f("MAXA", "МАКСА", 1..=255, b"r", Run::Wide(stat::maxa), &["value", "…"], "The largest value, with text as 0", Some(362), false),
    f("GEOMEAN", "СРГЕОМ", 1..=255, b"r", Run::Wide(stat::geomean), &["number", "…"], "The geometric mean", Some(319), false),
    f("AVEDEV", "СРОТКЛ", 1..=255, b"r", Run::Wide(stat::avedev), &["number", "…"], "The mean distance from the mean", Some(269), false),
    f("DEVSQ", "КВАДРОТКЛ", 1..=255, b"r", Run::Wide(stat::devsq), &["number", "…"], "The sum of squared deviations", Some(318), false),
    f("CORREL", "КОРРЕЛ", 2..=2, b"r", Run::Wide(stat::correl), &["range", "range"], "How closely two rows of numbers move together", Some(307), false),
    f("SLOPE", "НАКЛОН", 2..=2, b"r", Run::Wide(stat::slope), &["y_range", "x_range"], "The slope of the trend", Some(315), false),
    f("INTERCEPT", "ОТРЕЗОК", 2..=2, b"r", Run::Wide(stat::intercept), &["y_range", "x_range"], "Where the trend crosses zero", Some(311), false),
    f("FORECAST", "ПРЕДСКАЗ", 3..=3, b"vrr", Run::Wide(stat::forecast), &["x", "y_range", "x_range"], "A value on the trend", Some(309), false),
    f("FORECAST.LINEAR", "ПРЕДСКАЗ.ЛИНЕЙН", 3..=3, b"vrr", Run::Wide(stat::forecast), &["x", "y_range", "x_range"], "A value on the trend", None, true),
    f("PMT", "ПЛТ", 3..=5, b"v", Run::Each(money::pmt), &["rate", "periods", "amount", "final", "early"], "The payment on a loan", Some(59), false),
    f("IPMT", "ПРПЛТ", 4..=6, b"v", Run::Each(money::ipmt), &["rate", "period", "periods", "amount", "final", "early"], "The interest in a payment", Some(167), false),
    f("PPMT", "ОСПЛТ", 4..=6, b"v", Run::Each(money::ppmt), &["rate", "period", "periods", "amount", "final", "early"], "The principal in a payment", Some(168), false),
    f("PV", "ПС", 3..=5, b"v", Run::Each(money::pv), &["rate", "periods", "payment", "final", "early"], "What future payments are worth now", Some(56), false),
    f("FV", "БС", 3..=5, b"v", Run::Each(money::fv), &["rate", "periods", "payment", "amount", "early"], "What payments will grow to", Some(57), false),
    f("NPER", "КПЕР", 3..=5, b"v", Run::Each(money::nper), &["rate", "payment", "amount", "final", "early"], "How many payments", Some(58), false),
    f("RATE", "СТАВКА", 3..=6, b"v", Run::Each(money::rate), &["periods", "payment", "amount", "final", "early", "guess"], "The interest rate", Some(60), false),
    f("NPV", "ЧПС", 2..=255, b"v:r", Run::Wide(money::npv), &["rate", "value", "…"], "The present value of a cash flow", Some(11), false),
    f("IRR", "ВСД", 1..=2, b"rv", Run::Wide(money::irr), &["range", "guess"], "The rate of return", Some(62), false),
    f("XNPV", "ЧИСТНЗ", 3..=3, b"vrr", Run::Wide(money::xnpv), &["rate", "values", "dates"], "The present value by dates", None, false),
    f("XIRR", "ЧИСТВНДОХ", 2..=3, b"rrv", Run::Wide(money::xirr), &["values", "dates", "guess"], "The rate of return by dates", None, false),
    f("SLN", "АПЛ", 3..=3, b"v", Run::Each(money::sln), &["cost", "salvage", "life"], "Even depreciation for a period", Some(142), false),
    f("EFFECT", "ЭФФЕКТ", 2..=2, b"v", Run::Each(money::effect), &["rate", "periods"], "The effective yearly rate", None, false),
    f("NOMINAL", "НОМИНАЛ", 2..=2, b"v", Run::Each(money::nominal), &["rate", "periods"], "The nominal yearly rate", None, false),
    f("ISBLANK", "ЕПУСТО", 1..=1, b"e", Run::Each(math::isblank), &["value"], "TRUE for an empty cell", Some(129), false),
    f("ISNUMBER", "ЕЧИСЛО", 1..=1, b"e", Run::Each(math::isnumber), &["value"], "TRUE for a number", Some(128), false),
    f("ISTEXT", "ЕТЕКСТ", 1..=1, b"e", Run::Each(math::istext), &["value"], "TRUE for a text", Some(127), false),
    f("ISNONTEXT", "ЕНЕТЕКСТ", 1..=1, b"e", Run::Each(math::isnontext), &["value"], "TRUE for anything but a text", Some(190), false),
    f("ISLOGICAL", "ЕЛОГИЧ", 1..=1, b"e", Run::Each(math::islogical), &["value"], "TRUE for TRUE or FALSE", Some(198), false),
    f("ISERROR", "ЕОШИБКА", 1..=1, b"e", Run::Each(math::iserror), &["value"], "TRUE for an error", Some(3), false),
    f("ISERR", "ЕОШ", 1..=1, b"e", Run::Each(math::iserr), &["value"], "TRUE for an error other than #N/A", Some(126), false),
    f("ISNA", "ЕНД", 1..=1, b"e", Run::Each(math::isna), &["value"], "TRUE for #N/A", Some(2), false),
    f("ISEVEN", "ЕЧЁТН", 1..=1, b"v", Run::Each(math::iseven), &["number"], "TRUE for an even number", None, false),
    f("ISODD", "ЕНЕЧЁТ", 1..=1, b"v", Run::Each(math::isodd), &["number"], "TRUE for an odd number", None, false),
    f("N", "Ч", 1..=1, b"a", Run::Wide(math::n), &["value"], "The number, or 0", Some(131), false),
    f("NA", "НД", 0..=0, b"", Run::Each(math::na), &[], "The #N/A error", Some(10), false),
];

fn names() -> &'static HashMap<&'static str, usize> {
    static NAMES: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    NAMES.get_or_init(|| ALL.iter().enumerate().map(|(i, f)| (f.name, i)).collect())
}

/// Функция по имени прописными буквами.
pub fn find(name: &str) -> Option<&'static Function> {
    names().get(name).map(|i| &ALL[*i])
}

/// Русские имена пишут и через «ё», и через «е», и с латинской «X» на конце.
fn plain(name: &str) -> String {
    name.to_uppercase().replace('Ё', "Е").replace('X', "Х")
}

/// Английское имя функции по русскому.
fn english_name(name: &str) -> Option<&'static str> {
    static NAMES: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        ALL.iter()
            .map(|f| (plain(f.russian), f.name))
            .chain([("УСЛОВИЯ".into(), "IFS"), ("СЛУЧМЕЖДУ".into(), "RANDBETWEEN")])
            .collect()
    });
    names.get(&plain(name)).copied()
}

/// Имя, под которым функция известна здесь: без приставки новых версий Excel.
pub fn canonical(name: &str) -> &str {
    let bare = |s: &'static str| name.get(..s.len()).filter(|p| p.eq_ignore_ascii_case(s)).map(|_| &name[s.len()..]);
    bare("_xlfn._xlws.").or_else(|| bare("_xlfn.")).or_else(|| bare("_xlws.")).unwrap_or(name)
}

/// Переписывает имена функций, за которыми стоит скобка. `None` оставляет имя как есть.
pub fn map_calls(src: &str, f: impl Fn(&str) -> Option<String>) -> String {
    map_words(src, |_, word, tail| if tail.trim_start().starts_with('(') { f(word) } else { None })
}

/// Формула с английскими именами функций: их вводят и по-русски.
pub fn english(src: &str) -> String {
    if src.is_ascii() {
        return src.to_owned();
    }
    map_words(src, |before, word, tail| {
        if tail.trim_start().starts_with('(') {
            return english_name(word).map(ToOwned::to_owned);
        }
        let own = !before.ends_with('!') && !tail.starts_with('!');
        match word.to_uppercase().as_str() {
            "ИСТИНА" if own => Some("TRUE".into()),
            "ЛОЖЬ" if own => Some("FALSE".into()),
            _ => None,
        }
    })
}

/// Имена для файла Excel: новым функциям нужна приставка, иначе Excel их не узнает.
pub fn prefixed(src: &str) -> String {
    map_calls(src, |word| {
        let name = canonical(word).to_ascii_uppercase();
        let f = find(&name)?;
        Some(if f.newer { format!("_xlfn.{name}") } else { name })
    })
}

/// Обратное к [`prefixed`]. У незнакомых функций приставка остаётся.
pub fn unprefixed(src: &str) -> String {
    if !src.to_ascii_lowercase().contains("_xl") {
        return src.to_owned();
    }
    map_calls(src, |word| {
        let bare = canonical(word);
        (bare.len() < word.len() && find(&bare.to_ascii_uppercase()).is_some()).then(|| bare.to_owned())
    })
}
