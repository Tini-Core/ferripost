//! RRULE expansion engine: generates occurrence wall-times from a parsed
//! [`Recur`] rule. Kept separate from `recurrence.rs` (public API +
//! resource-level expansion) to keep both modules focused and under the
//! file-size limit.
//!
//! All calculation uses wall time + zone (see `tz.rs`) so DST transitions
//! come out right.

use super::ics::TimeInfo;
use super::recurrence::{ByDay, MAX_ITERATIONS, MAX_OCCURRENCES, Recur};
use super::tz::{DAY_MS, Wall, add_days, day_of_week, days_in_month, resolve_zone};

/// Generate occurrence start times from an RRULE, in wall time of the DTSTART
/// zone. Returns wall-clock times; the caller converts to UTC.
///
/// `seek_to_utc` (P1 #23): when set AND the rule has no `COUNT`, the
/// generation cursor fast-forwards to just before that UTC instant using
/// interval arithmetic (with a safety buffer for BYxxx filters). This lets an
/// old unbounded hourly/daily series reach the requested window instead of
/// exhausting the occurrence cap from DTSTART. `COUNT` semantics are
/// preserved: a rule with `COUNT` always generates from DTSTART.
pub(crate) fn expand_rrule(
    rule: &Recur,
    dtstart: &TimeInfo,
    limit: Option<i64>,
    seek_to_utc: Option<i64>,
) -> Vec<Wall> {
    let mut out = Vec::new();
    let zone = resolve_zone(dtstart.tzid.as_deref());
    let start_wall = dtstart.wall;
    let freq = rule.freq.as_str();
    let interval = rule.interval.max(1);
    let mut count: i64 = 0;
    let count_limit = rule.count.unwrap_or(i64::MAX);

    // UNTIL limit as UTC ms (inclusive)
    let until_utc: Option<i64> = rule.until.as_deref().and_then(|u| {
        let (wall, is_date, is_utc) = super::tz::parse_ics_datetime(u)?;
        if is_date {
            Some(wall.as_utc_ms() + DAY_MS - 1)
        } else if is_utc {
            Some(wall.as_utc_ms())
        } else {
            Some(zone.wall_to_utc_ms(wall))
        }
    });
    let until_utc = until_utc.or(limit);

    // Seek target: only for unbounded series (COUNT would break semantics).
    let seek = match (seek_to_utc, rule.count) {
        (Some(s), None) => Some(s),
        _ => None,
    };
    let start_utc = if dtstart.all_day {
        start_wall.as_utc_ms()
    } else {
        zone.wall_to_utc_ms(start_wall)
    };

    let mut iterations = 0usize;
    let mut current = start_wall;

    // For frequencies finer than daily we step by the base unit and filter.
    match freq {
        "DAILY" => {
            if let Some(s) = seek
                && s > start_utc
            {
                // Skip whole intervals, backing off 370 days for BYxxx filters.
                let intervals = ((s - start_utc) / DAY_MS) / interval;
                let safe = (intervals - 370).max(0);
                current = add_days(current, safe * interval);
            }
            loop {
                if iterations >= MAX_ITERATIONS || out.len() >= MAX_OCCURRENCES {
                    break;
                }
                iterations += 1;
                let utc = if dtstart.all_day {
                    current.as_utc_ms()
                } else {
                    zone.wall_to_utc_ms(current)
                };
                if let Some(u) = until_utc
                    && utc > u
                {
                    break;
                }
                if matches_recurrence(rule, &current, &start_wall) {
                    out.push(current);
                    count += 1;
                    if count >= count_limit {
                        break;
                    }
                }
                current = add_days(current, interval);
            }
        }
        "WEEKLY" => {
            let start_dow = day_of_week(start_wall).unwrap_or(0);
            let by_days: Vec<u8> = if rule.by_day.is_empty() {
                vec![start_dow]
            } else {
                rule.by_day.iter().map(|bd| bd.weekday).collect()
            };
            let mut week_start = start_wall;
            // Align to the week start (WKST, default Monday)
            let dow = day_of_week(week_start).unwrap_or(0);
            let back = (dow + 7 - rule.week_start) % 7;
            week_start = add_days(week_start, -(back as i64));
            if let Some(s) = seek
                && s > start_utc
            {
                // Skip whole week-intervals, backing off 8 weeks for filters.
                let weeks = ((s - start_utc) / (7 * DAY_MS)) / interval;
                let safe = (weeks - 8).max(0);
                week_start = add_days(week_start, safe * 7 * interval);
            }
            loop {
                if iterations >= MAX_ITERATIONS || out.len() >= MAX_OCCURRENCES {
                    break;
                }
                iterations += 1;
                for offset in 0..7i64 {
                    let day = add_days(week_start, offset);
                    let dow = day_of_week(day).unwrap_or(0);
                    if !by_days.contains(&dow) {
                        continue;
                    }
                    let candidate = Wall {
                        h: start_wall.h,
                        mi: start_wall.mi,
                        s: start_wall.s,
                        ..day
                    };
                    // Don't generate occurrences before DTSTART
                    if candidate.as_utc_ms() < start_wall.as_utc_ms() {
                        continue;
                    }
                    let utc = if dtstart.all_day {
                        candidate.as_utc_ms()
                    } else {
                        zone.wall_to_utc_ms(candidate)
                    };
                    if let Some(u) = until_utc
                        && utc > u
                    {
                        return out;
                    }
                    if matches_recurrence(rule, &candidate, &start_wall) {
                        out.push(candidate);
                        count += 1;
                        if count >= count_limit || out.len() >= MAX_OCCURRENCES {
                            return out;
                        }
                    }
                }
                week_start = add_days(week_start, 7 * interval);
            }
        }
        "MONTHLY" => {
            let mut month_start = Wall::date(start_wall.y, start_wall.m, 1);
            if let Some(s) = seek
                && s > start_utc
            {
                // Skip whole month-intervals, backing off 14 months for filters.
                let months = ((s - start_utc) / (30 * DAY_MS)) / interval;
                let safe = (months - 14).max(0);
                let total =
                    (month_start.y as i64) * 12 + (month_start.m as i64 - 1) + safe * interval;
                month_start = Wall::date((total / 12) as i16, (total % 12 + 1) as i8, 1);
            }
            loop {
                if iterations >= MAX_ITERATIONS || out.len() >= MAX_OCCURRENCES {
                    break;
                }
                iterations += 1;
                let dim = days_in_month(month_start.y, month_start.m);
                let mut days: Vec<i8> = Vec::new();
                if !rule.by_month_day.is_empty() {
                    for md in &rule.by_month_day {
                        let d = if *md < 0 { dim + 1 + *md } else { *md };
                        if d >= 1 && d <= dim {
                            days.push(d);
                        }
                    }
                } else if !rule.by_day.is_empty() {
                    for bd in &rule.by_day {
                        collect_monthly_byday(&mut days, month_start.y, month_start.m, bd);
                    }
                } else {
                    days.push(start_wall.d);
                }
                days.sort();
                days.dedup();
                // BYSETPOS
                if !rule.by_set_pos.is_empty() {
                    days = apply_set_pos(&days, &rule.by_set_pos);
                }
                for d in days {
                    let candidate = Wall {
                        y: month_start.y,
                        m: month_start.m,
                        d,
                        h: start_wall.h,
                        mi: start_wall.mi,
                        s: start_wall.s,
                    };
                    if candidate.as_utc_ms() < start_wall.as_utc_ms() {
                        continue;
                    }
                    let utc = if dtstart.all_day {
                        candidate.as_utc_ms()
                    } else {
                        zone.wall_to_utc_ms(candidate)
                    };
                    if let Some(u) = until_utc
                        && utc > u
                    {
                        return out;
                    }
                    if matches_recurrence(rule, &candidate, &start_wall) {
                        out.push(candidate);
                        count += 1;
                        if count >= count_limit || out.len() >= MAX_OCCURRENCES {
                            return out;
                        }
                    }
                }
                // Advance by interval months
                let total = (month_start.y as i64) * 12 + (month_start.m as i64 - 1) + interval;
                month_start = Wall::date((total / 12) as i16, (total % 12 + 1) as i8, 1);
            }
        }
        "YEARLY" => {
            let mut year = start_wall.y;
            if let Some(s) = seek
                && s > start_utc
            {
                // Skip whole year-intervals, backing off 2 years for filters.
                let years = ((s - start_utc) / (365 * DAY_MS)) / interval;
                let safe = (years - 2).max(0);
                year = year.saturating_add((safe * interval) as i16);
            }
            loop {
                if iterations >= MAX_ITERATIONS || out.len() >= MAX_OCCURRENCES {
                    break;
                }
                iterations += 1;
                let months: Vec<i8> = if rule.by_month.is_empty() {
                    vec![start_wall.m]
                } else {
                    rule.by_month.clone()
                };
                for m in months {
                    if !(1..=12).contains(&m) {
                        continue;
                    }
                    let dim = days_in_month(year, m);
                    let mut days: Vec<i8> = Vec::new();
                    if !rule.by_month_day.is_empty() {
                        for md in &rule.by_month_day {
                            let d = if *md < 0 { dim + 1 + *md } else { *md };
                            if d >= 1 && d <= dim {
                                days.push(d);
                            }
                        }
                    } else if !rule.by_day.is_empty() {
                        for bd in &rule.by_day {
                            collect_monthly_byday(&mut days, year, m, bd);
                        }
                    } else {
                        days.push(start_wall.d.min(dim));
                    }
                    days.sort();
                    days.dedup();
                    if !rule.by_set_pos.is_empty() {
                        days = apply_set_pos(&days, &rule.by_set_pos);
                    }
                    for d in days {
                        let candidate = Wall {
                            y: year,
                            m,
                            d,
                            h: start_wall.h,
                            mi: start_wall.mi,
                            s: start_wall.s,
                        };
                        if candidate.as_utc_ms() < start_wall.as_utc_ms() {
                            continue;
                        }
                        let utc = if dtstart.all_day {
                            candidate.as_utc_ms()
                        } else {
                            zone.wall_to_utc_ms(candidate)
                        };
                        if let Some(u) = until_utc
                            && utc > u
                        {
                            return out;
                        }
                        if matches_recurrence(rule, &candidate, &start_wall) {
                            out.push(candidate);
                            count += 1;
                            if count >= count_limit || out.len() >= MAX_OCCURRENCES {
                                return out;
                            }
                        }
                    }
                }
                year += interval as i16;
            }
        }
        "HOURLY" => {
            let mut current = start_wall;
            if let Some(s) = seek
                && s > start_utc
            {
                // Skip whole hour-intervals, backing off 72 h for filters/DST.
                let intervals = ((s - start_utc) / 3_600_000) / interval;
                let safe = (intervals - 72).max(0);
                let total_minutes =
                    (current.h as i64) * 60 + current.mi as i64 + safe * interval * 60;
                let add_d = total_minutes / 1440;
                let rem = total_minutes % 1440;
                current = Wall {
                    h: (rem / 60) as i8,
                    mi: (rem % 60) as i8,
                    ..add_days(current, add_d)
                };
            }
            loop {
                if iterations >= MAX_ITERATIONS || out.len() >= MAX_OCCURRENCES {
                    break;
                }
                iterations += 1;
                let utc = zone.wall_to_utc_ms(current);
                if let Some(u) = until_utc
                    && utc > u
                {
                    break;
                }
                if matches_recurrence(rule, &current, &start_wall) {
                    out.push(current);
                    count += 1;
                    if count >= count_limit {
                        break;
                    }
                }
                // Advance by interval hours
                let total_minutes = (current.h as i64) * 60 + current.mi as i64 + interval * 60;
                let add_d = total_minutes / 1440;
                let rem = total_minutes % 1440;
                current = Wall {
                    h: (rem / 60) as i8,
                    mi: (rem % 60) as i8,
                    ..add_days(current, add_d)
                };
            }
        }
        "MINUTELY" => {
            let mut current = start_wall;
            if let Some(s) = seek
                && s > start_utc
            {
                // Skip whole minute-intervals, backing off 3 days for filters.
                let intervals = ((s - start_utc) / 60_000) / interval;
                let safe = (intervals - 4320).max(0);
                let total_minutes = (current.h as i64) * 60 + current.mi as i64 + safe * interval;
                let add_d = total_minutes / 1440;
                let rem = total_minutes % 1440;
                current = Wall {
                    h: (rem / 60) as i8,
                    mi: (rem % 60) as i8,
                    ..add_days(current, add_d)
                };
            }
            loop {
                if iterations >= MAX_ITERATIONS || out.len() >= MAX_OCCURRENCES {
                    break;
                }
                iterations += 1;
                let utc = zone.wall_to_utc_ms(current);
                if let Some(u) = until_utc
                    && utc > u
                {
                    break;
                }
                if matches_recurrence(rule, &current, &start_wall) {
                    out.push(current);
                    count += 1;
                    if count >= count_limit {
                        break;
                    }
                }
                let total_minutes = (current.h as i64) * 60 + current.mi as i64 + interval;
                let add_d = total_minutes / 1440;
                let rem = total_minutes % 1440;
                current = Wall {
                    h: (rem / 60) as i8,
                    mi: (rem % 60) as i8,
                    ..add_days(current, add_d)
                };
            }
        }
        "SECONDLY" => {
            // Cap: secondly recurrence is rarely useful; generate up to limits.
            let mut utc = dtstart.utc_ms;
            if let Some(s) = seek
                && s > utc
            {
                // Skip whole second-intervals, backing off 1 day.
                let intervals = ((s - utc) / 1000) / interval;
                let safe = (intervals - 86_400).max(0);
                utc += safe * interval * 1000;
            }
            loop {
                if iterations >= MAX_ITERATIONS || out.len() >= MAX_OCCURRENCES {
                    break;
                }
                iterations += 1;
                if let Some(u) = until_utc
                    && utc > u
                {
                    break;
                }
                let wall = zone.utc_to_wall(utc);
                out.push(wall);
                count += 1;
                if count >= count_limit {
                    break;
                }
                utc += interval * 1000;
            }
        }
        _ => {
            // Unknown FREQ: just DTSTART
            out.push(start_wall);
        }
    }
    out
}

pub(crate) fn collect_monthly_byday(out: &mut Vec<i8>, y: i16, m: i8, bd: &ByDay) {
    let dim = days_in_month(y, m);
    let mut matching: Vec<i8> = Vec::new();
    for d in 1..=dim {
        let w = Wall::date(y, m, d);
        if day_of_week(w) == Some(bd.weekday) {
            matching.push(d);
        }
    }
    match bd.ordinal {
        Some(n) if n > 0 => {
            let idx = (n - 1) as usize;
            if idx < matching.len() {
                out.push(matching[idx]);
            }
        }
        Some(n) => {
            let idx = matching.len() as i8 + n;
            if idx >= 0 && (idx as usize) < matching.len() {
                out.push(matching[idx as usize]);
            }
        }
        None => out.extend(matching),
    }
}

pub(crate) fn apply_set_pos(days: &[i8], positions: &[i64]) -> Vec<i8> {
    let mut out = Vec::new();
    for &pos in positions {
        let idx = if pos > 0 {
            pos - 1
        } else {
            days.len() as i64 + pos
        };
        if idx >= 0 && (idx as usize) < days.len() {
            out.push(days[idx as usize]);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Filter candidate against BYMONTH / BYMONTHDAY / BYDAY constraints that
/// were not already applied during generation.
pub(crate) fn matches_recurrence(rule: &Recur, candidate: &Wall, start: &Wall) -> bool {
    if !rule.by_month.is_empty() && !rule.by_month.contains(&candidate.m) {
        return false;
    }
    if rule.freq == "DAILY"
        || rule.freq == "WEEKLY"
        || rule.freq == "HOURLY"
        || rule.freq == "MINUTELY"
        || rule.freq == "SECONDLY"
    {
        if !rule.by_month_day.is_empty() {
            let dim = days_in_month(candidate.y, candidate.m);
            let ok = rule.by_month_day.iter().any(|md| {
                let d = if *md < 0 { dim + 1 + *md } else { *md };
                d == candidate.d
            });
            if !ok {
                return false;
            }
        }
        if !rule.by_day.is_empty() && rule.freq != "WEEKLY" {
            let dow = day_of_week(*candidate).unwrap_or(0);
            let ok = rule.by_day.iter().any(|bd| {
                if bd.weekday != dow {
                    return false;
                }
                match bd.ordinal {
                    None => true,
                    Some(n) => {
                        // Ordinal within month
                        let dim = days_in_month(candidate.y, candidate.m);
                        let mut matching: Vec<i8> = Vec::new();
                        for d in 1..=dim {
                            let w = Wall::date(candidate.y, candidate.m, d);
                            if day_of_week(w) == Some(bd.weekday) {
                                matching.push(d);
                            }
                        }
                        let idx = if n > 0 {
                            n - 1
                        } else {
                            matching.len() as i8 + n
                        };
                        idx >= 0
                            && (idx as usize) < matching.len()
                            && matching[idx as usize] == candidate.d
                    }
                }
            });
            if !ok {
                return false;
            }
        }
    }
    let _ = start;
    true
}
