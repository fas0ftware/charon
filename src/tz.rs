//! Local time for the log, without a time-zone crate or libc: the system's own zone file
//! (`$TZ` or `/etc/localtime`, TZif format) and, past its last transition, the POSIX rule
//! at its end (`CET-1CEST,M3.5.0,M10.5.0/3`). Anything unreadable falls back to UTC.

use std::path::Path;

/// One zone: transitions (UTC seconds) with the offset and name from each, then a rule.
#[derive(Debug, Clone)]
pub struct Zone {
    times: Vec<i64>,
    kinds: Vec<(i32, String)>, // per transition: UTC offset in seconds, abbreviation
    first: (i32, String),      // before the first transition
    rule: Option<Rule>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    std: (i32, String),
    dst: Option<((i32, String), When, When)>,
}

/// Mm.w.d/time: day d (0 = Sunday) of week w (5 = last) of month m, at `secs` local time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct When {
    month: u32,
    week: u32,
    day: u32,
    secs: i64,
}

impl Zone {
    pub fn utc() -> Zone {
        Zone {
            times: vec![],
            kinds: vec![],
            first: (0, "UTC".into()),
            rule: None,
        }
    }

    /// The zone this computer is in.
    pub fn local() -> Zone {
        let path = match std::env::var("TZ") {
            Ok(v) if !v.is_empty() => {
                let v = v.trim_start_matches(':');
                if v.starts_with('/') {
                    v.to_string()
                } else if v.contains("..") {
                    return Zone::utc();
                } else if let Some(rule) = parse_rule(v) {
                    return Zone {
                        rule: Some(rule),
                        ..Zone::utc()
                    };
                } else {
                    format!("/usr/share/zoneinfo/{v}")
                }
            }
            _ => "/etc/localtime".to_string(),
        };
        Zone::from_file(Path::new(&path)).unwrap_or_else(Zone::utc)
    }

    pub fn from_file(p: &Path) -> Option<Zone> {
        let data = std::fs::read(p).ok()?;
        if data.len() > 1 << 20 {
            return None;
        }
        parse_tzif(&data)
    }

    /// UTC offset (seconds) and abbreviation at `t` (seconds since 1970, UTC).
    pub fn at(&self, t: i64) -> (i32, &str) {
        match self.times.iter().rposition(|&x| x <= t) {
            None if self.times.is_empty() => match &self.rule {
                Some(r) => r.at(t),
                None => (self.first.0, &self.first.1),
            },
            None => (self.first.0, &self.first.1),
            Some(i) if i + 1 == self.times.len() => match &self.rule {
                Some(r) => r.at(t),
                None => (self.kinds[i].0, &self.kinds[i].1),
            },
            Some(i) => (self.kinds[i].0, &self.kinds[i].1),
        }
    }

    /// "22:52:10 +03" for a log line.
    pub fn clock(&self, t: i64) -> String {
        let (off, name) = self.at(t);
        let s = (t + off as i64).rem_euclid(86400);
        format!("{:02}:{:02}:{:02} {name}", s / 3600, s % 3600 / 60, s % 60)
    }
}

impl Rule {
    pub fn at(&self, t: i64) -> (i32, &str) {
        let Some((dst, start, end)) = &self.dst else {
            return (self.std.0, &self.std.1);
        };
        let year = civil_from_days((t + self.std.0 as i64).div_euclid(86400)).0;
        let on = start.utc(year, self.std.0);
        let off = end.utc(year, dst.0);
        let in_dst = if on < off {
            on <= t && t < off
        } else {
            !(off <= t && t < on)
        };
        if in_dst {
            (dst.0, &dst.1)
        } else {
            (self.std.0, &self.std.1)
        }
    }
}

impl When {
    /// The moment (UTC) this rule fires in `year`, while the offset before it is `offset`.
    fn utc(&self, year: i64, offset: i32) -> i64 {
        let first = days_from_civil(year, self.month, 1);
        let weekday = (first + 4).rem_euclid(7) as u32; // 1970-01-01 was a Thursday
        let mut day = 1 + (self.day + 7 - weekday) % 7 + (self.week - 1) * 7;
        let len = month_len(year, self.month);
        while day > len {
            day -= 7;
        }
        (first + day as i64 - 1) * 86400 + self.secs - offset as i64
    }
}

fn parse_tzif(d: &[u8]) -> Option<Zone> {
    if d.len() < 44 || &d[..4] != b"TZif" {
        return None;
    }
    let counts = |h: &[u8]| -> Option<[usize; 6]> {
        let mut c = [0usize; 6];
        for (i, v) in c.iter_mut().enumerate() {
            *v = u32::from_be_bytes(h.get(20 + 4 * i..24 + 4 * i)?.try_into().ok()?) as usize;
        }
        Some(c) // isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt
    };
    let block = |c: [usize; 6], tsize: usize| {
        c[3] * tsize + c[3] + c[4] * 6 + c[5] + c[2] * (tsize + 4) + c[1] + c[0]
    };
    let c1 = counts(d)?;
    let (mut body, mut c, mut tsize) = (44, c1, 4);
    if d[4] >= b'2' {
        // Version 2+: skip the 32-bit block, read the 64-bit one.
        let h2 = 44 + block(c1, 4);
        c = counts(d.get(h2..)?)?;
        body = h2 + 44;
        tsize = 8;
    }
    let (timecnt, typecnt, charcnt) = (c[3], c[4], c[5]);
    if typecnt == 0 || typecnt > 256 || timecnt > 100_000 || d.len() < body + block(c, tsize) {
        return None;
    }
    let mut times = Vec::with_capacity(timecnt);
    for i in 0..timecnt {
        let b = &d[body + i * tsize..body + (i + 1) * tsize];
        times.push(if tsize == 8 {
            i64::from_be_bytes(b.try_into().ok()?)
        } else {
            i32::from_be_bytes(b.try_into().ok()?) as i64
        });
    }
    let idx_at = body + timecnt * tsize;
    let types_at = idx_at + timecnt;
    let chars_at = types_at + typecnt * 6;
    let chars = &d[chars_at..chars_at + charcnt];
    let mut types = Vec::with_capacity(typecnt);
    for i in 0..typecnt {
        let t = &d[types_at + 6 * i..types_at + 6 * i + 6];
        let off = i32::from_be_bytes(t[..4].try_into().ok()?);
        let start = t[5] as usize;
        let name = chars.get(start..).unwrap_or(&[]);
        let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
        types.push((off, clean(&String::from_utf8_lossy(name))));
    }
    let mut kinds = Vec::with_capacity(timecnt);
    for i in 0..timecnt {
        kinds.push(types.get(d[idx_at + i] as usize)?.clone());
    }
    // Before the first transition: the first standard-time type (RFC 8536, 3.2).
    let first = (0..typecnt)
        .find(|&i| d[types_at + 6 * i + 4] == 0)
        .map(|i| types[i].clone())
        .unwrap_or(types[0].clone());
    let rule = if tsize == 8 {
        let footer = &d[body + block(c, 8)..];
        let text = String::from_utf8_lossy(footer);
        text.trim_start_matches('\n')
            .split('\n')
            .next()
            .and_then(parse_rule)
    } else {
        None
    };
    Some(Zone {
        times,
        kinds,
        first,
        rule,
    })
}

/// Abbreviations go into a log line: printable ASCII only, short.
fn clean(s: &str) -> String {
    let s: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '-')
        .take(8)
        .collect();
    if s.is_empty() {
        "?".into()
    } else {
        s
    }
}

/// A POSIX TZ string: `<+03>-3`, `UTC0`, `CET-1CEST,M3.5.0,M10.5.0/3`. Only M rules.
pub fn parse_rule(s: &str) -> Option<Rule> {
    let mut p = Parser {
        s: s.as_bytes(),
        i: 0,
    };
    let std_name = p.name()?;
    let std_off = -p.offset()?;
    if p.done() {
        return Some(Rule {
            std: (std_off, std_name),
            dst: None,
        });
    }
    let dst_name = p.name()?;
    let dst_off = if p.peek() == Some(b',') {
        std_off + 3600
    } else {
        -p.offset()?
    };
    p.eat(b',')?;
    let start = p.when()?;
    p.eat(b',')?;
    let end = p.when()?;
    if !p.done() {
        return None;
    }
    Some(Rule {
        std: (std_off, std_name),
        dst: Some(((dst_off, dst_name), start, end)),
    })
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn done(&self) -> bool {
        self.i == self.s.len()
    }
    fn eat(&mut self, b: u8) -> Option<()> {
        (self.peek() == Some(b)).then(|| self.i += 1)
    }
    fn name(&mut self) -> Option<String> {
        let start = self.i;
        let n = if self.eat(b'<').is_some() {
            while self.peek()? != b'>' {
                self.i += 1;
            }
            let n = &self.s[start + 1..self.i];
            self.i += 1;
            n
        } else {
            while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
                self.i += 1;
            }
            &self.s[start..self.i]
        };
        (n.len() >= 3).then(|| clean(&String::from_utf8_lossy(n)))
    }
    fn num(&mut self) -> Option<i64> {
        let start = self.i;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.i += 1;
        }
        if self.i == start || self.i - start > 3 {
            return None;
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse()
            .ok()
    }
    /// [+-]hh[:mm[:ss]] in seconds.
    fn offset(&mut self) -> Option<i32> {
        let sign = if self.eat(b'-').is_some() {
            -1
        } else {
            self.eat(b'+');
            1
        };
        let mut secs = self.num()? * 3600;
        if self.eat(b':').is_some() {
            secs += self.num()? * 60;
            if self.eat(b':').is_some() {
                secs += self.num()?;
            }
        }
        (secs <= 167 * 3600).then_some(sign * secs as i32)
    }
    fn when(&mut self) -> Option<When> {
        self.eat(b'M')?;
        let month = self.num()? as u32;
        self.eat(b'.')?;
        let week = self.num()? as u32;
        self.eat(b'.')?;
        let day = self.num()? as u32;
        let secs = if self.eat(b'/').is_some() {
            self.offset()? as i64
        } else {
            7200
        };
        ((1..=12).contains(&month) && (1..=5).contains(&week) && day <= 6).then_some(When {
            month,
            week,
            day,
            secs,
        })
    }
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn month_len(y: i64, m: u32) -> u32 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (H. Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(y: i64, m: u32, d: u32, h: i64, min: i64) -> i64 {
        days_from_civil(y, m, d) * 86400 + h * 3600 + min * 60
    }

    #[test]
    fn civil_round_trip() {
        for z in [-800_000, -1, 0, 1, 20_000, 20_793, 2_000_000] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(civil_from_days(20_793), (2026, 12, 6));
    }

    #[test]
    fn fixed_rules() {
        let r = parse_rule("<+03>-3").unwrap();
        assert_eq!(r.at(0), (10800, "+03"));
        assert_eq!(parse_rule("UTC0").unwrap().at(0), (0, "UTC"));
        assert_eq!(parse_rule("<-0330>3:30").unwrap().at(0).0, -12600);
    }

    #[test]
    fn europe_switches_on_the_last_sundays() {
        let r = parse_rule("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        // 2026: summer time from 29 March 01:00 UTC to 25 October 01:00 UTC
        assert_eq!(r.at(t(2026, 3, 29, 0, 59)), (3600, "CET"));
        assert_eq!(r.at(t(2026, 3, 29, 1, 0)), (7200, "CEST"));
        assert_eq!(r.at(t(2026, 10, 25, 0, 59)), (7200, "CEST"));
        assert_eq!(r.at(t(2026, 10, 25, 1, 0)), (3600, "CET"));
    }

    #[test]
    fn southern_summer_wraps_the_new_year() {
        let r = parse_rule("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(r.at(t(2026, 1, 15, 0, 0)).1, "AEDT");
        assert_eq!(r.at(t(2026, 7, 15, 0, 0)).1, "AEST");
        assert_eq!(r.at(t(2026, 12, 15, 0, 0)).1, "AEDT");
    }

    #[test]
    fn bad_rules_are_refused() {
        for bad in [
            "",
            "X0",
            "CET-1CEST,J60,M10.5.0",
            "CET-1CEST,M13.1.0,M10.5.0",
            "CET-1CEST,M3.5.0",
            "<+03-3",
            "CET-1000",
        ] {
            assert!(parse_rule(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn system_zone_files_when_present() {
        let ist = Path::new("/usr/share/zoneinfo/Europe/Istanbul");
        if let Some(z) = Zone::from_file(ist) {
            assert_eq!(z.clock(t(2026, 12, 6, 19, 52) + 10), "22:52:10 +03");
            assert_eq!(z.at(t(2010, 1, 1, 0, 0)), (7200, "EET")); // before 2016 Turkey had winter time
        }
        if let Some(z) = Zone::from_file(Path::new("/usr/share/zoneinfo/Europe/Berlin")) {
            assert_eq!(z.at(t(2031, 7, 1, 12, 0)), (7200, "CEST")); // past the table: the rule
            assert_eq!(z.at(t(2031, 1, 1, 12, 0)), (3600, "CET"));
        }
        assert!(Zone::from_file(Path::new("/etc/hostname")).is_none());
    }

    #[test]
    fn garbage_does_not_panic() {
        let mut d = b"TZif2".to_vec();
        d.resize(200, 0xff);
        assert!(parse_tzif(&d).is_none());
        let mut d = b"TZif2".to_vec();
        d.resize(44, 0);
        d.extend_from_slice(&[0; 10]);
        let _ = parse_tzif(&d);
    }
}
