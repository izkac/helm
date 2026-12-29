import type { JobInfo, Observation } from "../generated/api";
import { filterText } from "../transferOptions";

export function transferFacts(job: JobInfo, observation?: Observation): string[] {
  const summary = job.transfer;
  if (!summary && !observation?.transfer) return [];
  const counts = observation?.transfer ?? summary;
  const facts: string[] = [];
  if (summary?.filter) facts.push(filterText(summary.filter));
  if (counts?.filter_counts) {
    const { files_excluded, folders_pruned, folders_not_created } = counts.filter_counts;
    facts.push(`${files_excluded} files excluded · ${folders_pruned} folders pruned · ${folders_not_created} folders not created`);
  }
  const verified = counts?.verified_files ?? 0;
  if (verified || counts?.verify_failed_files || observation?.current_item?.verification) {
    facts.push(`${verified} files verified · ${counts?.verify_failed_files ?? 0} verification failures`);
  }
  if (job.state === "Completed" && verified > 0 && observation?.file_outcomes.split_known &&
      verified === observation.file_outcomes.succeeded && observation.file_outcomes.skipped === 0) {
    facts.push("Every file verified");
  }
  return facts;
}
