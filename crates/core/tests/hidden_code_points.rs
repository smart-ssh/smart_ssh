//! The filter's deceptive-Unicode set equals the shared list that the
//! frontend's `HIDDEN_CHARS` is checked against too (issue #2331).

#![allow(clippy::unwrap_used)]

use ssh_manager_core::filter::is_deceptive_unicode;

fn listed() -> Vec<(u32, u32)> {
    include_str!("fixtures/hidden_code_points.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| match l.split_once('-') {
            Some((a, b)) => (
                u32::from_str_radix(a, 16).unwrap(),
                u32::from_str_radix(b, 16).unwrap(),
            ),
            None => {
                let v = u32::from_str_radix(l.trim(), 16).unwrap();
                (v, v)
            }
        })
        .collect()
}

#[test]
fn filter_set_equals_shared_list() {
    let ranges = listed();
    for cp in 0x80..=0x10FFFFu32 {
        let Some(c) = char::from_u32(cp) else {
            continue;
        };
        let in_list = ranges.iter().any(|(a, b)| (*a..=*b).contains(&cp));
        assert_eq!(is_deceptive_unicode(c), in_list, "U+{cp:04X}");
    }
}
