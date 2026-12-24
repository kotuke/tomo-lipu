//! Подпись времени в списке документов.

use rune::LocalTime;

use crate::lang::is_russian;
use crate::tr;

const DAY: i64 = 86_400;
const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const WEEKDAYS_RU: [&str; 7] = ["Воскресенье", "Понедельник", "Вторник", "Среда", "Четверг", "Пятница", "Суббота"];

fn day(epoch_ms: i64, t: &LocalTime) -> i64 {
    (epoch_ms.div_euclid(1000) + i64::from(t.offset)).div_euclid(DAY)
}

/// Сегодня это время, вчера «Yesterday», в пределах недели день недели, раньше дата.
pub fn label(epoch_ms: i64, now_ms: i64) -> String {
    label_at(epoch_ms, LocalTime::at(epoch_ms), now_ms, LocalTime::at(now_ms))
}

fn label_at(epoch_ms: i64, t: LocalTime, now_ms: i64, now: LocalTime) -> String {
    let days = day(epoch_ms, &t);
    let ru = is_russian();
    let names = if ru { WEEKDAYS_RU } else { WEEKDAYS };
    match day(now_ms, &now) - days {
        0 if ru => format!("{}:{:02}", t.hour, t.minute),
        0 => {
            let hour = (t.hour + 11) % 12 + 1;
            format!("{hour}:{:02} {}", t.minute, if t.hour < 12 { "AM" } else { "PM" })
        }
        1 => tr!("Yesterday").into(),
        // 1970-01-01 был четвергом.
        2..=6 => names[(days + 4).rem_euclid(7) as usize].into(),
        _ if ru => format!("{:02}.{:02}.{:02}", t.day, t.month, t.year.rem_euclid(100)),
        _ => format!("{}/{}/{:02}", t.month, t.day, t.year.rem_euclid(100)),
    }
}

/// Полночь, после которой подписи пора обновить.
pub fn next_midnight(now_ms: i64) -> i64 {
    let now = LocalTime::at(now_ms);
    ((day(now_ms, &now) + 1) * DAY - i64::from(now.offset)) * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_follow_the_local_calendar_day() {
        // 2026-12-23 09:05 по UTC+3. Полночь по местному времени это 21:00 UTC накануне.
        let now = 1_798_005_900_000;
        let hour = 3_600_000;
        let show = |ms| label_at(ms, LocalTime::at_offset(ms, 10_800), now, LocalTime::at_offset(now, 10_800));
        assert_eq!(show(now), "9:05 AM");
        assert_eq!(show(now - 9 * hour), "12:05 AM");
        assert_eq!(show(now - 10 * hour), "Yesterday");
        assert_eq!(show(now - 48 * hour), "Monday");
        assert_eq!(show(now - 6 * 24 * hour), "Thursday");
        assert_eq!(show(now - 7 * 24 * hour), "12/16/26");
        assert_eq!(show(now + 24 * hour), "12/24/26");
        crate::lang::in_russian(|| {
            assert_eq!(show(now + 5 * hour), "14:05");
            assert_eq!(show(now - 10 * hour), "Вчера");
            assert_eq!(show(now - 48 * hour), "Понедельник");
            assert_eq!(show(now - 7 * 24 * hour), "16.12.26");
        });
    }
}
