import { createSignal } from "solid-js";
import { CoreError } from "../coreError";
import type { ArchivePasswordDecision, ArchivePasswordQuestion, JobInfo } from "../generated/api";
import type { dispatch, execute } from "../coreCommandGateway";

export interface ArchivePasswordPrompt {
  archive: string;
  skip?: boolean;
  rejected?: boolean;
  create?: boolean;
  answer: (decision: ArchivePasswordDecision, password?: string) => Promise<void>;
}

function passwordError(error: unknown) {
  if (!(error instanceof CoreError) || typeof error.api.kind !== "object") return undefined;
  const kind = error.api.kind;
  if ("archive_password_required" in kind) return { archive: kind.archive_password_required.archive, rejected: false };
  if ("archive_password_rejected" in kind) return { archive: kind.archive_password_rejected.archive, rejected: true };
}

export class ArchivePasswordCancelled extends Error {
  constructor() { super("Archive unlock cancelled."); }
}

export type WithArchivePassword = <T>(original: () => Promise<T>, signal?: AbortSignal) => Promise<T>;

export function archivePasswordGate(send: typeof execute) {
  const [prompt, setPrompt] = createSignal<ArchivePasswordPrompt | null>(null);

  async function run<T>(original: () => Promise<T>, signal?: AbortSignal): Promise<T> {
    if (signal?.aborted) throw new ArchivePasswordCancelled();
    try {
      return await original();
    } catch (error) {
      const target = passwordError(error);
      if (signal?.aborted) throw new ArchivePasswordCancelled();
      if (!target || prompt()) throw error;
      return new Promise<T>((resolve, reject) => {
        let settled = false;
        function finish() {
          settled = true;
          signal?.removeEventListener("abort", cancel);
          setPrompt(null);
        }
        function cancel() {
          finish();
          reject(new ArchivePasswordCancelled());
        }
        signal?.addEventListener("abort", cancel, { once: true });
        function ask(current: NonNullable<ReturnType<typeof passwordError>>) {
          setPrompt({ ...current, answer: async (decision, password) => {
            if (settled) return;
            if (decision === "Cancel") { cancel(); return; }
            await send("archive.unlock", { archive: current.archive, password });
            if (settled) return;
            try {
              const result = await original();
              if (settled) return;
              finish();
              resolve(result);
            } catch (retryError) {
              if (settled) return;
              const next = passwordError(retryError);
              if (next?.archive === current.archive) throw retryError;
              if (next) {
                ask(next);
                return;
              }
              finish();
              reject(retryError);
            }
          } });
        }
        ask(target);
      });
    }
  }
  return { prompt, run };
}

export function answerArchiveJob(
  send: typeof execute,
  dispatchCommand: typeof dispatch,
  job: Pick<JobInfo, "id" | "generation">,
  question: ArchivePasswordQuestion,
): ArchivePasswordPrompt["answer"] {
  return async (decision, password) => {
    if (decision === "Retry" && question.purpose === "Read") {
      await send("archive.unlock", { archive: question.archive, password });
    }
    await dispatchCommand({ ResolveArchivePassword: {
      job: job.id,
      decision,
      expected_generation: job.generation,
      ...(decision === "Retry" && question.purpose === "Create" ? { password } : {}),
    } });
  };
}

export function archivePasswordFailure(error: unknown): string {
  return passwordError(error)?.rejected ? "That password is incorrect. Try again." :
    error instanceof Error ? error.message : "Unable to answer the archive password request.";
}
