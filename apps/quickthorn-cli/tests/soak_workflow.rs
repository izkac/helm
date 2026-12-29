//! Structural check of `.github/workflows/soak.yml` (spec `soak-release-gate`,
//! "Nightly soak workflow is committed and dispatchable" / "Both platforms are
//! gated", task 7.3 of `copy-engine-throughput`): the smoke suite runs on a
//! Linux and a Windows runner, each uploads its own JSONL report under a
//! distinct artifact name, and the workflow stays manually dispatchable while
//! repository CI is disabled.
//!
//! The workspace carries no YAML parser, so this reads the file's GitHub
//! Actions layout by indentation: two-space job keys under `jobs:`, and the
//! `name:` under each job's `actions/upload-artifact` step. That is enough to
//! prove the obligations above without adding a dependency for one test.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

const SMOKE_COMMAND: &str = "soak all --profile smoke --check --report";

struct Job {
    id: String,
    runs_on: Option<String>,
    body: Vec<String>,
}

impl Job {
    fn artifact_name(&self) -> Option<String> {
        let upload = self.body.iter().position(|line| {
            line.trim_start()
                .starts_with("uses: actions/upload-artifact")
        })?;
        self.body[upload + 1..]
            .iter()
            .take_while(|line| !line.trim_start().starts_with("- "))
            .find_map(|line| line.trim_start().strip_prefix("name:"))
            .map(|name| name.trim().trim_matches('"').to_owned())
    }

    fn contains(&self, needle: &str) -> bool {
        self.body.iter().any(|line| line.contains(needle))
    }
}

fn workflow_text() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/soak.yml");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// Split the `jobs:` block into its jobs (two-space-indented keys).
fn jobs(text: &str) -> Vec<Job> {
    let mut jobs: Vec<Job> = Vec::new();
    let mut in_jobs = false;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            in_jobs = line.trim_end() == "jobs:";
            continue;
        }
        if !in_jobs {
            continue;
        }
        if indent == 2 && line.trim_end().ends_with(':') {
            jobs.push(Job {
                id: line.trim().trim_end_matches(':').to_owned(),
                runs_on: None,
                body: Vec::new(),
            });
            continue;
        }
        let Some(job) = jobs.last_mut() else {
            continue;
        };
        if indent == 4 {
            if let Some(runner) = line.trim_start().strip_prefix("runs-on:") {
                job.runs_on = Some(runner.trim().to_owned());
            }
        }
        job.body.push(line.to_owned());
    }
    jobs
}

fn job_on<'a>(jobs: &'a [Job], runner: &str) -> &'a Job {
    jobs.iter()
        .find(|job| job.runs_on.as_deref() == Some(runner))
        .unwrap_or_else(|| {
            let seen: Vec<(&str, Option<&str>)> = jobs
                .iter()
                .map(|job| (job.id.as_str(), job.runs_on.as_deref()))
                .collect();
            panic!("soak.yml must have a job on `{runner}`; jobs seen: {seen:?}")
        })
}

#[test]
fn soak_workflow_runs_the_smoke_suite_on_linux_and_windows_with_distinct_reports() {
    let text = workflow_text();
    let jobs = jobs(&text);
    let linux = job_on(&jobs, "ubuntu-latest");
    let windows = job_on(&jobs, "windows-latest");

    for job in [linux, windows] {
        assert!(
            job.contains(SMOKE_COMMAND),
            "job `{}` must run `{SMOKE_COMMAND}`",
            job.id
        );
        assert!(
            job.contains("dev-fixtures"),
            "job `{}` must build quickthorn-cli with the dev-fixtures feature the soak command needs",
            job.id
        );
        assert!(
            job.contains("--release"),
            "job `{}` must run the release build",
            job.id
        );
    }

    let linux_artifact = linux
        .artifact_name()
        .expect("the Linux job must upload its report artifact");
    let windows_artifact = windows
        .artifact_name()
        .expect("the Windows job must upload its report artifact");
    assert_ne!(
        linux_artifact, windows_artifact,
        "each platform must upload its own report under a distinct artifact name"
    );
    assert!(
        windows.contains("AWS_LC_SYS_PREBUILT_NASM: \"1\""),
        "the Windows job must set AWS_LC_SYS_PREBUILT_NASM (the untracked .cargo/config.toml \
         does not reach the runner)"
    );
    assert!(
        text.lines().any(|line| line.trim() == "workflow_dispatch:"),
        "the workflow must stay manually dispatchable"
    );
}
