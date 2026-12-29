use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::file::{blame, history, parse_blame, HistoryCommit};
use crate::git_test_repo::Repo;
use crate::latest::{Latest, Poll};

/// `a.txt` is committed, edited, renamed to `b.txt`, then edited again.
fn renamed_repo() -> Option<(Repo, Vec<&'static str>)> {
    let repo = Repo::new()?;
    repo.write("a.txt", "one\ntwo\n");
    repo.git(&["add", "."]);
    repo.commit("first");
    repo.write("a.txt", "one\ntwo\nthree\n");
    repo.commit("second");
    repo.git(&["mv", "a.txt", "b.txt"]);
    repo.commit("rename");
    repo.write("b.txt", "zero\none\ntwo\nthree\n");
    repo.commit("fourth");
    Some((repo, vec!["fourth", "rename", "second", "first"]))
}

fn all_pages(repo: &Repo, limit: usize) -> Vec<HistoryCommit> {
    pages_of(repo, "b.txt", limit)
}

fn pages_of(repo: &Repo, path: &str, limit: usize) -> Vec<HistoryCommit> {
    let mut commits: Vec<HistoryCommit> = Vec::new();
    let mut start = None;
    loop {
        let page = history(
            &repo.root,
            Path::new(path),
            start.as_deref(),
            commits.len(),
            limit,
            &repo.cancel,
        )
        .unwrap();
        assert!(page.commits.len() <= limit);
        start = page.start;
        commits.extend(page.commits);
        if !page.has_more {
            return commits;
        }
    }
}

#[test]
fn history_follows_a_rename_and_names_the_path_in_each_commit() {
    let Some((repo, summaries)) = renamed_repo() else {
        return;
    };
    let commits = all_pages(&repo, 50);
    let got: Vec<_> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(got, summaries);
    let paths: Vec<_> = commits.iter().map(|c| c.path.to_str().unwrap()).collect();
    assert_eq!(paths, ["b.txt", "b.txt", "a.txt", "a.txt"]);
    // The rename commit's parent still has the old name.
    assert_eq!(commits[1].parent_path, Path::new("a.txt"));
    assert_eq!(commits[0].parent_path, Path::new("b.txt"));
    for pair in commits.windows(2) {
        assert_eq!(pair[0].parent.as_deref(), Some(pair[1].oid.as_str()));
    }
    assert_eq!(commits[3].parent, None);
    assert!(commits.iter().all(|c| c.author == "Tester" && c.time > 0));
}

#[test]
fn history_pages_resume_across_the_rename() {
    let Some((repo, summaries)) = renamed_repo() else {
        return;
    };
    for limit in [1, 2, 3] {
        let got: Vec<_> = all_pages(&repo, limit)
            .into_iter()
            .map(|c| c.summary)
            .collect();
        assert_eq!(got, summaries, "page size {limit}");
    }
}

#[test]
fn history_of_an_unborn_branch_is_empty() {
    let Some(repo) = Repo::new() else { return };
    repo.write("a.txt", "x\n");
    repo.git(&["add", "."]);
    let page = history(&repo.root, Path::new("a.txt"), None, 0, 50, &repo.cancel).unwrap();
    assert!(page.commits.is_empty() && !page.has_more);
}

/// Regression (group 1 review): resuming from the last listed commit walked
/// only its ancestors and lost the other side of a merge.
#[test]
fn history_pages_keep_both_sides_of_a_merge() {
    let Some(repo) = Repo::new() else { return };
    repo.write("f.txt", "1\n2\n3\n4\n5\n");
    repo.git(&["add", "."]);
    repo.commit("base");
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("f.txt", "one\n2\n3\n4\n5\n");
    repo.commit("side edit");
    repo.git(&["checkout", "-q", "-"]);
    repo.write("f.txt", "1\n2\n3\n4\nfive\n");
    repo.commit("main edit");
    repo.git_as_tester(&["merge", "-q", "--no-edit", "side"])
        .unwrap();
    let full: Vec<_> = pages_of(&repo, "f.txt", 50)
        .into_iter()
        .map(|c| c.oid)
        .collect();
    for summary in ["base", "side edit", "main edit"] {
        assert!(
            pages_of(&repo, "f.txt", 50)
                .iter()
                .any(|c| c.summary == summary),
            "{summary} must be listed"
        );
    }
    for limit in [1, 2] {
        let paged: Vec<_> = pages_of(&repo, "f.txt", limit)
            .into_iter()
            .map(|c| c.oid)
            .collect();
        assert_eq!(paged, full, "page size {limit}");
    }
}

#[test]
fn history_refuses_an_empty_page() {
    let Some((repo, _)) = renamed_repo() else {
        return;
    };
    let error = history(&repo.root, Path::new("b.txt"), None, 0, 0, &repo.cancel).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

/// Regression (group 1 review): bad fields and cut-off records must not read
/// as a valid blame.
#[test]
fn blame_parser_rejects_bad_times_and_truncated_records() {
    let oid = "a".repeat(40);
    let good = format!("{oid} 1 1 1\nauthor A\nauthor-time 5\nsummary s\n\tline\n");
    assert_eq!(parse_blame(good.as_bytes()).unwrap()[0].time, 5);
    let bad_time = format!("{oid} 1 1 1\nauthor A\nauthor-time soon\nsummary s\n\tline\n");
    assert_eq!(
        parse_blame(bad_time.as_bytes()).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    let truncated = format!("{good}{oid} 2 2\n");
    assert_eq!(
        parse_blame(truncated.as_bytes()).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

#[test]
fn blame_reports_only_the_requested_lines() {
    let Some((repo, _)) = renamed_repo() else {
        return;
    };
    let commits = all_pages(&repo, 50);
    let (fourth, first) = (&commits[0], &commits[3]);
    let lines = blame(&repo.root, Path::new("b.txt"), 1, 3, &repo.cancel).unwrap();
    let got: Vec<_> = lines.iter().map(|l| (l.line, l.oid.as_str())).collect();
    assert_eq!(
        got,
        [
            (1, fourth.oid.as_str()),
            (2, first.oid.as_str()),
            (3, first.oid.as_str())
        ]
    );
    assert_eq!(lines[0].summary, "fourth");
    assert_eq!(lines[1].summary, "first");
    assert!(lines.iter().all(|l| l.author == "Tester" && l.time > 0));

    let window = blame(&repo.root, Path::new("b.txt"), 2, 2, &repo.cancel).unwrap();
    assert_eq!(window.len(), 1);
    assert_eq!(window[0].line, 2);
    assert!(blame(&repo.root, Path::new("b.txt"), 0, 2, &repo.cancel).is_err());
}

#[test]
fn cancelled_reader_stops_before_running_git() {
    let Some((repo, _)) = renamed_repo() else {
        return;
    };
    let cancel = AtomicBool::new(true);
    let error = history(&repo.root, Path::new("b.txt"), None, 0, 50, &cancel).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    let error = blame(&repo.root, Path::new("b.txt"), 1, 2, &cancel).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
}

fn wait_done<T>(latest: &mut Latest<T>) -> std::io::Result<T>
where
    T: Send + 'static,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match latest.poll() {
            Poll::Done(result) => return result,
            Poll::Pending => std::thread::sleep(Duration::from_millis(1)),
            Poll::Idle => panic!("no request running"),
        }
        assert!(Instant::now() < deadline, "request never finished");
    }
}

/// Cursor movement: each new request supersedes the last. A fake runner
/// counts launches and concurrent runs instead of starting Git.
#[test]
fn rapid_requests_run_one_at_a_time_and_skip_superseded_work() {
    let launches = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Mutex::new(()));
    let threads = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let mut latest = Latest::default();
    let hold = gate.lock().unwrap();
    for index in 0..20_usize {
        let (counted, active, max_active, gate, threads) = (
            launches.clone(),
            active.clone(),
            max_active.clone(),
            gate.clone(),
            threads.clone(),
        );
        latest
            .start(move |cancel: &AtomicBool| {
                counted.fetch_add(1, Ordering::SeqCst);
                threads.lock().unwrap().insert(std::thread::current().id());
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(now, Ordering::SeqCst);
                // The first request keeps running until the test releases it,
                // so every later one queues behind it.
                if index == 0 {
                    drop(gate.lock());
                }
                let cancelled = cancel.load(Ordering::SeqCst);
                active.fetch_sub(1, Ordering::SeqCst);
                if cancelled && index != 19 {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                Ok(index)
            })
            .unwrap();
        if index == 0 {
            let deadline = Instant::now() + Duration::from_secs(10);
            while launches.load(Ordering::SeqCst) == 0 {
                assert!(Instant::now() < deadline, "first request never launched");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    drop(hold);
    assert_eq!(wait_done(&mut latest).unwrap(), 19);
    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    // The running request plus the last one: the eighteen in between never ran.
    assert_eq!(launches.load(Ordering::SeqCst), 2);
    // Regression (group 1 review): one worker serves every request instead of
    // a thread per request queued behind the running one.
    assert_eq!(threads.lock().unwrap().len(), 1);
    assert!(matches!(latest.poll(), Poll::Idle));
}

#[test]
fn cancel_signals_the_running_request_and_forgets_it() {
    let started = Arc::new(AtomicBool::new(false));
    let saw_cancel = Arc::new(AtomicBool::new(false));
    let mut latest = Latest::default();
    let (s, c) = (started.clone(), saw_cancel.clone());
    latest
        .start(move |cancel: &AtomicBool| {
            s.store(true, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !cancel.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            c.store(cancel.load(Ordering::SeqCst), Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "request never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(latest.poll(), Poll::Pending));
    latest.cancel();
    assert!(matches!(latest.poll(), Poll::Idle));
    // The next request waits for the cancelled one to stop.
    latest.start(|_: &AtomicBool| Ok(())).unwrap();
    wait_done(&mut latest).unwrap();
    assert!(saw_cancel.load(Ordering::SeqCst));
}

/// Review finding (group 1, round 2): a request that panics must not leave
/// the runner waiting on a dead worker.
#[test]
fn a_panicking_request_does_not_wedge_the_runner() {
    let mut latest = Latest::default();
    latest
        .start(|_: &AtomicBool| -> std::io::Result<u32> { panic!("request failed") })
        .unwrap();
    assert!(wait_done(&mut latest).is_err());
    latest.start(|_: &AtomicBool| Ok(7)).unwrap();
    assert_eq!(wait_done(&mut latest).unwrap(), 7);
}
