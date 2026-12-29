import { createSignal } from "solid-js";
import type { ArchiveTestSummary, JobInfo, Observation, SourceSummary } from "../generated/api";

export interface ArchiveTestReport {
  summary: ArchiveTestSummary;
  archives: SourceSummary;
}

export function archiveTestReport(observation: Observation | undefined): ArchiveTestReport | undefined {
  if (observation?.archive_test && "Modify" in observation.route) {
    return { summary: observation.archive_test, archives: observation.route.Modify.targets };
  }
}

export function createArchiveTestResults(onError: (message: string) => void) {
  const [reports, setReports] = createSignal<ArchiveTestReport[]>([]);
  const seen = new Set<number>();

  async function onTerminalJob(job: JobInfo, readDetail: () => Promise<Observation>) {
    if (job.verb !== "test-archive" || (job.state !== "Completed" && job.state !== "CompletedWithErrors")) return;
    if (seen.has(job.id)) return;
    seen.add(job.id);
    try {
      const report = archiveTestReport(await readDetail());
      if (report) setReports((previous) => [...previous, report]);
    } catch (error) {
      seen.delete(job.id);
      onError(error instanceof Error ? error.message : String(error));
    }
  }

  return {
    onTerminalJob,
    current: () => reports()[0],
    dismiss: () => setReports((previous) => previous.slice(1)),
  };
}
