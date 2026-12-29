import { describe, expect, it } from "vitest";

import type { JobInfo } from "../generated/api";
import { groupHistory, type HistoryListItem } from "./historyGroups";

// A named zone with DST and a fixed locale keep the labels deterministic on
// any machine; one test below covers the runtime's own zone and locale.
const ZONE = "Europe/Ljubljana";
const LOCALE = "en-GB";

let nextId = 1;
function job(finish: string | null): JobInfo {
  return {
    id: nextId++,
    verb: "copy",
    state: "Completed",
    progress: { items_done: 1, items_total: 1, bytes_done: 1, bytes_total: 1 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    finish_time: finish === null ? null : new Date(finish).getTime(),
  };
}

function group(jobs: JobInfo[], now: string): HistoryListItem[] {
  return groupHistory(jobs, { now: new Date(now), locale: LOCALE, timeZone: ZONE });
}

function headings(items: HistoryListItem[]) {
  return items.flatMap((item) => (item.kind === "heading" ? [{ label: item.label, date: item.date }] : []));
}

function keys(items: HistoryListItem[]): string[] {
  return items.flatMap((item) => (item.kind === "heading" ? [item.key] : []));
}

/** Heading label → ids of the rows listed under it, in list order. */
function sections(items: HistoryListItem[]): [string, number[]][] {
  const out: [string, number[]][] = [];
  for (const item of items) {
    if (item.kind === "heading") out.push([item.label, []]);
    else out.at(-1)?.[1].push(item.job.id);
  }
  return out;
}

describe("groupHistory — day headings", () => {
  it("shows Today, Yesterday and the weekday for jobs from today, yesterday and five days ago, newest first", () => {
    // Sunday 6 December 2026, 15:00 local.
    const now = "2026-12-06T15:00:00+01:00";
    const today1 = job("2026-12-06T14:00:00+01:00");
    const today2 = job("2026-12-06T09:00:00+01:00");
    const yesterday = job("2026-12-05T20:00:00+01:00");
    const fiveAgo = job("2026-12-01T08:00:00+01:00");

    const items = group([today1, today2, yesterday, fiveAgo], now);

    expect(headings(items)).toEqual([
      { label: "Today", date: "Sunday 6 December" },
      { label: "Yesterday", date: "Saturday 5 December" },
      { label: "Tuesday", date: "1 December" },
    ]);
    expect(sections(items)).toEqual([
      ["Today", [today1.id, today2.id]],
      ["Yesterday", [yesterday.id]],
      ["Tuesday", [fiveAgo.id]],
    ]);
  });

  it("uses the weekday up to six days back and day + month from seven days back", () => {
    const now = "2026-12-06T15:00:00+01:00";
    const sixAgo = job("2026-11-30T23:59:00+01:00");
    const sevenAgo = job("2026-11-29T12:00:00+01:00");

    expect(headings(group([sixAgo, sevenAgo], now))).toEqual([
      { label: "Monday", date: "30 November" },
      { label: "29 November", date: undefined },
    ]);
  });

  it("adds the year for days in another year than now", () => {
    // Saturday 2 January 2027.
    const now = "2027-01-02T10:00:00+01:00";
    const newYearsDay = job("2027-01-01T00:30:00+01:00");
    const newYearsEve = job("2026-12-31T23:30:00+01:00");
    const lastYearOld = job("2026-12-20T12:00:00+01:00");
    const twoYearsOld = job("2025-12-28T12:00:00+01:00");

    expect(headings(group([newYearsDay, newYearsEve, lastYearOld, twoYearsOld], now))).toEqual([
      { label: "Yesterday", date: "Friday 1 January" },
      { label: "Thursday", date: "31 December 2026" },
      { label: "20 December 2026", date: undefined },
      { label: "28 December 2025", date: undefined },
    ]);
  });

  it("splits the New Year boundary at local midnight", () => {
    const now = "2027-01-01T00:10:00+01:00";
    const afterMidnight = job("2027-01-01T00:05:00+01:00");
    const beforeMidnight = job("2026-12-31T23:59:00+01:00");

    expect(sections(group([afterMidnight, beforeMidnight], now))).toEqual([
      ["Today", [afterMidnight.id]],
      ["Yesterday", [beforeMidnight.id]],
    ]);
    expect(headings(group([beforeMidnight], now))).toEqual([
      // en-GB puts a comma after the weekday once the year is shown.
      { label: "Yesterday", date: "Thursday, 31 December 2026" },
    ]);
  });

  it("keeps the spring-forward day whole: 00:30 before and 03:30 after the change are both that day", () => {
    // Clocks went from 02:00 CET to 03:00 CEST on Sunday 29 March 2026.
    const now = "2026-03-29T12:00:00+02:00";
    const afterChange = job("2026-03-29T03:30:00+02:00");
    const beforeChange = job("2026-03-29T00:30:00+01:00");
    const dayBefore = job("2026-03-28T23:30:00+01:00");

    expect(sections(group([afterChange, beforeChange, dayBefore], now))).toEqual([
      ["Today", [afterChange.id, beforeChange.id]],
      ["Yesterday", [dayBefore.id]],
    ]);
  });

  it("puts a job at 00:30 the day after a DST change on that day, not on the UTC date", () => {
    // 00:30 CEST on 30 March is still 29 March in UTC.
    const now = "2026-03-30T08:00:00+02:00";
    const justAfterMidnight = job("2026-03-30T00:30:00+02:00");

    expect(headings(group([justAfterMidnight], now))).toEqual([{ label: "Today", date: "Monday 30 March" }]);
  });

  it("counts calendar days across the 23-hour DST day, not elapsed hours", () => {
    // From 29 March 00:15 CET to 30 March 00:30 CEST only 23h15m pass, yet it is
    // the previous calendar day; one more day back is 28 March (Saturday).
    const now = "2026-03-30T00:30:00+02:00";
    const yesterday = job("2026-03-29T00:15:00+01:00");
    const twoAgo = job("2026-03-28T00:45:00+01:00");

    expect(headings(group([yesterday, twoAgo], now))).toEqual([
      { label: "Yesterday", date: "Sunday 29 March" },
      { label: "Saturday", date: "28 March" },
    ]);
  });

  it("counts calendar days across the 25-hour DST day in autumn", () => {
    // Clocks went from 03:00 CEST back to 02:00 CET on Sunday 25 October 2026.
    const now = "2026-10-26T23:30:00+01:00";
    const yesterdayEarly = job("2026-10-25T00:15:00+02:00");
    const twoAgoLate = job("2026-10-24T23:45:00+02:00");

    expect(headings(group([yesterdayEarly, twoAgoLate], now))).toEqual([
      { label: "Yesterday", date: "Sunday 25 October" },
      { label: "Saturday", date: "24 October" },
    ]);
  });

  it("lists jobs without a finish time last under Time unknown, in window order", () => {
    const now = "2026-12-06T15:00:00+01:00";
    const legacyA = job(null);
    const today = job("2026-12-06T09:00:00+01:00");
    const legacyB = job(null);
    const older = job("2026-11-02T09:00:00+01:00");

    const items = group([legacyA, today, legacyB, older], now);

    expect(sections(items)).toEqual([
      ["Today", [today.id]],
      ["2 November", [older.id]],
      ["Time unknown", [legacyA.id, legacyB.id]],
    ]);
    expect(headings(items).at(-1)).toEqual({ label: "Time unknown", date: undefined });
  });

  it("labels a finish time later than now (clock moved back) by its date", () => {
    const now = "2026-12-06T15:00:00+01:00";
    expect(headings(group([job("2026-12-07T09:00:00+01:00")], now))).toEqual([
      { label: "7 December", date: undefined },
    ]);
  });

  it("returns nothing for an empty History", () => {
    expect(group([], "2026-12-06T15:00:00+01:00")).toEqual([]);
  });

  it("uses the runtime's own zone and locale by default", () => {
    const now = new Date(2026, 11, 6, 15, 0);
    const today = job(null);
    today.finish_time = new Date(2026, 11, 6, 0, 5).getTime();
    const yesterday = job(null);
    yesterday.finish_time = new Date(2026, 11, 5, 23, 55).getTime();
    const items = groupHistory([today, yesterday], { now });

    expect(headings(items).map((h) => h.label)).toEqual(["Today", "Yesterday"]);
    expect(headings(items)[0]?.date).toBe(
      new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long" }).format(now),
    );
  });
});

describe("groupHistory — paging never repeats a heading", () => {
  const now = "2026-12-06T15:00:00+01:00";
  const today = job("2026-12-06T12:00:00+01:00");
  const yesterdayLate = job("2026-12-05T22:00:00+01:00");
  const yesterdayMid = job("2026-12-05T21:00:00+01:00");
  const yesterdayEarly = job("2026-12-05T08:00:00+01:00");
  const thursday = job("2026-12-03T08:00:00+01:00");
  const october = job("2026-10-01T08:00:00+01:00");
  const legacy = job(null);
  const page1 = [today, yesterdayLate, yesterdayMid];
  const page2 = [yesterdayEarly, thursday, october, legacy];

  it("continues the open day across the page boundary under one heading", () => {
    const first = group(page1, now);
    const both = group([...page1, ...page2], now);

    expect(new Set(keys(both)).size).toBe(keys(both).length);
    // Headings from page 1 keep their keys and order when page 2 arrives.
    expect(keys(both).slice(0, keys(first).length)).toEqual(keys(first));
    expect(sections(both)).toEqual([
      ["Today", [today.id]],
      ["Yesterday", [yesterdayLate.id, yesterdayMid.id, yesterdayEarly.id]],
      ["Thursday", [thursday.id]],
      ["1 October", [october.id]],
      ["Time unknown", [legacy.id]],
    ]);
  });

  it("never repeats a heading even when a page's order goes back to an earlier day", () => {
    const today1 = job("2026-12-06T12:00:00+01:00");
    const yesterday = job("2026-12-05T12:00:00+01:00");
    const today2 = job("2026-12-06T11:00:00+01:00");
    const items = group([today1, yesterday, today2], now);

    expect(keys(items)).toHaveLength(2);
    expect(sections(items)).toEqual([
      ["Today", [today1.id, today2.id]],
      ["Yesterday", [yesterday.id]],
    ]);
  });
});
