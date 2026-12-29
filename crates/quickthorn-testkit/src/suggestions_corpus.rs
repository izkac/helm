//! Frozen Decision-12 families. No host paths, clock, or external randomness.
//!
//! testkit already depends on core; reading its gate avoids a reverse dependency.
use quickthorn_core::suggestions::{
    evaluate::{Scenario, TraceVisit},
    GateRecord, SuggestionDay,
};

/// SplitMix64: explicitly wrapping arithmetic makes the stream portable.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn pick(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n.max(1))) as u32
    }
    fn zipf(&mut self, n: u32, exponent: f64) -> u32 {
        let sum: f64 = (1..=n).map(|i| f64::from(i).powf(-exponent)).sum();
        let mut draw = (self.next() >> 11) as f64 / ((1u64 << 53) as f64) * sum;
        for i in 1..=n {
            draw -= f64::from(i).powf(-exponent);
            if draw < 0.0 {
                return i - 1;
            }
        }
        n.saturating_sub(1)
    }
}

/// Generate all seven independent replay histories from the registered record.
pub fn generate(gate: &GateRecord) -> Vec<Scenario> {
    let corpus = &gate.corpus;
    let mut rng = Rng(corpus.seed);
    let mut scenarios = Vec::new();
    for family in corpus.families.names() {
        let mut events = Vec::new();
        let favorites: Vec<_> = (0..corpus.favorites)
            .map(|i| format!("/corpus/{family}/favorite-{i:02}"))
            .collect();
        for day in 1..=corpus.days_per_family {
            let sessions = if family == "many-sessions" {
                corpus.families.many_sessions.sessions_per_day
            } else {
                1
            };
            let session = u64::from((day - 1) * sessions + 1);
            if day == 1 {
                for path in &favorites {
                    push(&mut events, day, session, "history", true, path.clone());
                }
            }
            let mut destinations = Vec::new();
            for _ in 0..corpus.jump_tasks_per_day {
                let path = match family {
                    "steady-working-set" | "many-sessions" => {
                        let f = &corpus.families.steady_working_set;
                        if rng.pick(100) < f.one_off_noise_percent {
                            format!("/corpus/{family}/noise-{}-{}", day, destinations.len())
                        } else {
                            format!(
                                "/corpus/{family}/project-{:02}",
                                rng.zipf(f.projects, f.zipf)
                            )
                        }
                    }
                    "context-switch" => {
                        let f = &corpus.families.context_switch;
                        let (set, size) = if (f.set_a_day_start..=f.set_a_day_end).contains(&day) {
                            ("a", f.set_a_size)
                        } else {
                            ("b", f.set_b_size)
                        };
                        if rng.pick(100) < f.one_off_noise_percent {
                            format!("/corpus/{family}/noise-{}-{}", day, destinations.len())
                        } else {
                            format!(
                                "/corpus/{family}/project-{set}-{:02}",
                                rng.zipf(size, f.zipf)
                            )
                        }
                    }
                    "periodic" => format!(
                        "/corpus/{family}/daily-{:02}",
                        rng.pick(corpus.families.periodic.daily_folders)
                    ),
                    "exploration-bursts" => format!(
                        "/corpus/{family}/project-{:02}",
                        rng.pick(corpus.families.exploration_bursts.steady_folders)
                    ),
                    "duplicate-names" => {
                        let f = &corpus.families.duplicate_names;
                        let project = rng.pick(f.projects);
                        let child = rng.pick(f.children.len() as u32) as usize;
                        format!(
                            "/corpus/{family}/project-{project:02}/{}",
                            f.children[child]
                        )
                    }
                    "favorites-overlap" => {
                        let f = &corpus.families.favorites_overlap;
                        if rng.pick(100) < f.favorite_popularity_percent {
                            favorites[rng.pick(f.favorite_count) as usize].clone()
                        } else {
                            format!(
                                "/corpus/{family}/project-{:02}",
                                rng.pick(corpus.families.steady_working_set.projects)
                            )
                        }
                    }
                    _ => unreachable!("registered families"),
                };
                destinations.push(path);
            }
            if family == "periodic" {
                let f = &corpus.families.periodic;
                if day % f.weekly_period_days == 0 {
                    destinations
                        .extend((0..f.weekly_visits).map(|_| format!("/corpus/{family}/weekly")));
                }
                if (day - 1) % f.monthly_period_days + 1 == f.monthly_day {
                    destinations
                        .extend((0..f.monthly_visits).map(|_| format!("/corpus/{family}/monthly")));
                }
            }
            if family == "exploration-bursts"
                && corpus.families.exploration_bursts.burst_days.contains(&day)
            {
                destinations.extend(
                    (0..corpus.families.exploration_bursts.one_offs_per_burst_day)
                        .map(|i| format!("/corpus/{family}/explore-{day}-{i}")),
                );
            }
            // Shuffle supplemental visits into the day, rather than grouping all
            // weekly/monthly visits consecutively (which would erase tasks).
            for i in (1..destinations.len()).rev() {
                let j = rng.pick((i + 1) as u32) as usize;
                destinations.swap(i, j);
            }
            let count = destinations.len();
            for (index, path) in destinations.into_iter().enumerate() {
                let session = session + (index * sessions as usize / count) as u64;
                if rng.pick(100) < corpus.adjacent_walk_percent {
                    // Walk every ancestor, from root toward the destination.
                    let segments: Vec<_> = path.trim_start_matches('/').split('/').collect();
                    let mut ancestor = String::new();
                    for segment in segments.iter().take(segments.len().saturating_sub(1)) {
                        ancestor.push('/');
                        ancestor.push_str(segment);
                        push(
                            &mut events,
                            day,
                            session,
                            "adjacent",
                            false,
                            ancestor.clone(),
                        );
                    }
                }
                let favorite = favorites.contains(&path);
                push(&mut events, day, session, "jump", favorite, path);
            }
        }
        scenarios.push(Scenario {
            family: family.into(),
            events,
        });
    }
    scenarios
}

fn push(
    events: &mut Vec<TraceVisit>,
    day: u32,
    session: u64,
    origin: &str,
    favorite: bool,
    path: String,
) {
    // A fixed epoch; only differences in days influence ranking.
    let date = SuggestionDay::from_utc_day(i64::from(day - 1)).unwrap_or(SuggestionDay {
        year: 1970,
        month: 1,
        day: 1,
    });
    events.push(TraceVisit {
        v: 1,
        seq: events.len() as u64 + 1,
        day: format!("{:04}-{:02}-{:02}", date.year, date.month, date.day),
        session,
        tab: 1,
        origin: origin.into(),
        favorite,
        path,
    });
}
