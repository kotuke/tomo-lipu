//! Сопоставление двух последовательностей: какие элементы остались на месте.

/// Столько отличий ещё ищем точно. Дальше память растёт квадратично, а документ всё равно переписан.
const MOST_EDITS: usize = 2000;

/// Для каждого элемента `a` его пара в `b`. Пары идут по порядку (наибольшая общая
/// подпоследовательность, алгоритм Майерса). Если отличий слишком много, в середине совпадут
/// только элементы, для которых верен `anchor`.
pub fn align<T>(a: &[T], b: &[T], eq: impl Fn(&T, &T) -> bool, anchor: impl Fn(&T) -> bool) -> Vec<Option<usize>> {
    let mut out = vec![None; a.len()];
    let head = a.iter().zip(b).take_while(|(x, y)| eq(x, y)).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| eq(x, y)).count();
    for (i, pair) in out.iter_mut().enumerate().take(head) {
        *pair = Some(i);
    }
    for i in 1..=tail {
        out[a.len() - i] = Some(b.len() - i);
    }
    let (n, m) = (a.len() - head - tail, b.len() - head - tail);
    let same = |x: usize, y: usize| eq(&a[head + x], &b[head + y]);
    if let Some(pairs) = myers(n, m, MOST_EDITS, same) {
        for (x, y) in pairs {
            out[head + x] = Some(head + y);
        }
    } else {
        let xs: Vec<usize> = (0..n).filter(|x| anchor(&a[head + x])).collect();
        let ys: Vec<usize> = (0..m).filter(|y| anchor(&b[head + y])).collect();
        let pairs = myers(xs.len(), ys.len(), usize::MAX, |x, y| same(xs[x], ys[y]));
        for (x, y) in pairs.unwrap_or_default() {
            out[head + xs[x]] = Some(head + ys[y]);
        }
    }
    out
}

fn myers(n: usize, m: usize, most: usize, same: impl Fn(usize, usize) -> bool) -> Option<Vec<(usize, usize)>> {
    if n == 0 || m == 0 {
        return Some(Vec::new());
    }
    let most = most.min(n + m);
    // `trace[d][k]`: самая дальняя позиция в `a` на диагонали `2k − d` после `d` отличий.
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut last = vec![0; 1];
    let found = 'search: {
        for d in 0..=most {
            let mut now = vec![0; d + 1];
            for k in 0..=d {
                let diag = 2 * k as isize - d as isize;
                let mut x = if d == 0 {
                    0
                } else {
                    // Шаг вниз берёт элемент из `b`, шаг вправо убирает элемент из `a`.
                    let down = (k < d).then(|| last[k]);
                    let right = (k > 0).then(|| last[k - 1] + 1);
                    down.max(right).unwrap_or(0)
                };
                let y = x as isize - diag;
                if x > n || y < 0 || y as usize > m {
                    // За краем: дальше эта диагональ не продвинется.
                    now[k] = x.min(n + 1);
                    continue;
                }
                let mut y = y as usize;
                while x < n && y < m && same(x, y) {
                    x += 1;
                    y += 1;
                }
                now[k] = x;
                if x >= n && y >= m {
                    trace.push(now);
                    break 'search true;
                }
            }
            last.clone_from(&now);
            trace.push(now);
        }
        false
    };
    if !found {
        return None;
    }
    let mut pairs = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..trace.len()).rev() {
        let k = ((x as isize - y as isize + d as isize) / 2) as usize;
        let start = if d == 0 {
            (0, 0)
        } else {
            let prev = &trace[d - 1];
            let down = (k < d).then(|| prev[k]);
            let right = (k > 0).then(|| prev[k - 1] + 1);
            let sx = down.max(right).unwrap_or(0);
            (sx, (sx as isize - (x as isize - y as isize)) as usize)
        };
        while x > start.0 {
            x -= 1;
            y -= 1;
            pairs.push((x, y));
        }
        if d > 0 {
            let prev = &trace[d - 1];
            let right = k > 0 && prev[k - 1] + 1 == x && (k == d || prev[k - 1] + 1 >= prev[k]);
            if right { x -= 1 } else { y -= 1 }
        }
    }
    pairs.reverse();
    Some(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(a: &str, b: &str) -> String {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let pairs = align(&a, &b, |x, y| x == y, |_| false);
        let mut last = None;
        pairs
            .iter()
            .enumerate()
            .filter_map(|(i, j)| Some((i, (*j)?)))
            .map(|(i, j)| {
                assert!(last < Some(j), "пары идут по порядку");
                last = Some(j);
                assert_eq!(a[i], b[j]);
                a[i]
            })
            .collect()
    }

    /// Длина общей подпоследовательности простым способом: с ней сверяем быстрый.
    fn longest(a: &str, b: &str) -> usize {
        let b: Vec<char> = b.chars().collect();
        let mut row = vec![0; b.len() + 1];
        for x in a.chars() {
            let mut diag = 0;
            for (j, y) in b.iter().enumerate() {
                let up = row[j + 1];
                row[j + 1] = if x == *y { diag + 1 } else { up.max(row[j]) };
                diag = up;
            }
        }
        row[b.len()]
    }

    #[test]
    fn keeps_as_much_as_possible() {
        assert_eq!(kept("abcabba", "cbabac").len(), 4);
        assert_eq!(kept("", "abc"), "");
        assert_eq!(kept("abc", ""), "");
        assert_eq!(kept("same", "same"), "same");
        let mut seed = 7_u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n
        };
        for _ in 0..2000 {
            let mut word = || (0..next(12)).map(|_| char::from(b'a' + next(3) as u8)).collect::<String>();
            let (a, b) = (word(), word());
            assert_eq!(kept(&a, &b).len(), longest(&a, &b), "{a} {b}");
        }
    }

    #[test]
    fn a_rewritten_text_still_finds_its_anchors() {
        let a: Vec<u32> = (0..5000).collect();
        let mut b: Vec<u32> = (10_000..15_000).collect();
        b[100] = 4000;
        let pairs = align(&a, &b, |x, y| x == y, |x| *x == 4000);
        assert_eq!(pairs.iter().flatten().collect::<Vec<_>>(), [&100]);
    }
}
