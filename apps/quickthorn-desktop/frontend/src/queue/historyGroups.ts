/**
 * Day headings for the History list (queue-ui spec "History rows are grouped
 * under day headings"; design decision 8).
 *
 * Pure: the loaded History jobs in window order (newest finished first) in,
 * a flat list of headings and rows out, so a list renderer can treat headings
 * as non-selectable items. Days are local calendar days of `finish_time` in
 * the runtime's zone; labels and dates go through `Intl` with the runtime's
 * locale, as `historyRow.ts` formats the finish time. Rows keep window order
 * inside their day, and each day gets one heading however many loaded pages
 * it spans. Jobs without a finish time (recovered from an older journal) go
 * last under "Time unknown".
 */
import type { JobInfo } from "../generated/api";

export type HistoryListItem =
  | { kind: "heading"; key: string; label: string; date?: string }
  | { kind: "row"; job: JobInfo };

export interface HistoryGroupOptions {
  now: Date;
  /** Defaults to the runtime's locale. */
  locale?: string;
  /** Defaults to the runtime's local zone. */
  timeZone?: string;
}

const DAY_MS = 86_400_000;
/** Today, yesterday and five more days are named by weekday; older days by date. */
const WEEKDAY_DAYS = 7;
const UNKNOWN_KEY = "unknown";

interface CalendarDay {
  year: number;
  /** Days since 1970-01-01 of this calendar date — differences count calendar days, never elapsed hours. */
  ordinal: number;
  key: string;
}

export function groupHistory(jobs: readonly JobInfo[], options: HistoryGroupOptions): HistoryListItem[] {
  const { locale, timeZone } = options;
  // Numeric parts in a fixed Latin-digit Gregorian form, so they parse on any locale.
  const parts = new Intl.DateTimeFormat("en-US", {
    timeZone,
    calendar: "gregory",
    numberingSystem: "latn",
    year: "numeric",
    month: "numeric",
    day: "numeric",
  });
  const formatter = (fields: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(locale, { ...fields, timeZone });
  const weekday = formatter({ weekday: "long" });
  const dayMonth = formatter({ day: "numeric", month: "long" });
  const dayMonthYear = formatter({ day: "numeric", month: "long", year: "numeric" });
  const fullDate = formatter({ weekday: "long", day: "numeric", month: "long" });
  const fullDateYear = formatter({ weekday: "long", day: "numeric", month: "long", year: "numeric" });

  const calendarDay = (ms: number): CalendarDay => {
    const field: Partial<Record<Intl.DateTimeFormatPartTypes, number>> = {};
    for (const part of parts.formatToParts(ms)) field[part.type] = Number(part.value);
    const year = field.year ?? 0;
    const month = field.month ?? 1;
    const day = field.day ?? 1;
    const key = `day:${year}-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}`;
    return { year, ordinal: Date.UTC(year, month - 1, day) / DAY_MS, key };
  };

  const today = calendarDay(options.now.getTime());
  const heading = (ms: number, day: CalendarDay): HistoryListItem => {
    const sameYear = day.year === today.year;
    const age = today.ordinal - day.ordinal;
    if (age === 0 || age === 1) {
      const date = (sameYear ? fullDate : fullDateYear).format(ms);
      return { kind: "heading", key: day.key, label: age === 0 ? "Today" : "Yesterday", date };
    }
    const date = (sameYear ? dayMonth : dayMonthYear).format(ms);
    if (age > 1 && age < WEEKDAY_DAYS) {
      return { kind: "heading", key: day.key, label: weekday.format(ms), date };
    }
    return { kind: "heading", key: day.key, label: date };
  };

  const days = new Map<string, { heading: HistoryListItem; rows: HistoryListItem[] }>();
  const unknown: HistoryListItem[] = [];
  for (const job of jobs) {
    const row: HistoryListItem = { kind: "row", job };
    if (job.finish_time == null) {
      unknown.push(row);
      continue;
    }
    const day = calendarDay(job.finish_time);
    let group = days.get(day.key);
    if (group === undefined) {
      group = { heading: heading(job.finish_time, day), rows: [] };
      days.set(day.key, group);
    }
    group.rows.push(row);
  }

  const items: HistoryListItem[] = [];
  for (const group of days.values()) items.push(group.heading, ...group.rows);
  if (unknown.length > 0) items.push({ kind: "heading", key: UNKNOWN_KEY, label: "Time unknown" }, ...unknown);
  return items;
}
