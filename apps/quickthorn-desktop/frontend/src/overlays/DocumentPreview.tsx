import { createEffect, createMemo, createSignal, For, onCleanup, Show, type JSX } from "solid-js";
import { Dynamic } from "solid-js/web";
import type {
  FormattedTextPreview,
  KeyValueItem,
  KeyValuePreview,
  MarkdownNode,
  TableWindow,
} from "../generated/api";
import {
  segmentClasses,
  segmentWindowLines,
  type FilePreviewController,
  type PreviewQueryFn,
} from "./filePreview";
import { ReaderNavigation, StepButton } from "./ReaderNavigation";
import { PdfPreview } from "./PdfPreview";
import { pageBeyondEdge, type PageDirection } from "./pageBeyondEdge";
import { readRichTable, TABLE_COLUMNS, TABLE_ROWS, type RichKind } from "./richPreview";

function Markdown({ node }: { node: MarkdownNode }): JSX.Element {
  const children = () => <For each={node.children ?? []}>{(child) => <Markdown node={child} />}</For>;
  switch (node.kind) {
    case "heading": return <Dynamic component={headings[node.level - 1] ?? "h6"}>{children()}</Dynamic>;
    case "paragraph": return <p>{children()}</p>;
    case "block-quote": return <blockquote>{children()}</blockquote>;
    case "list": return node.start == null
      ? <ul>{children()}</ul>
      : <ol start={node.start}>{children()}</ol>;
    case "list-item": return <li>{children()}</li>;
    case "code-block": return <figure class="reader-code">
      <Show when={node.language}>{(language) => <figcaption>{language()}</figcaption>}</Show>
      <pre><code>{children()}</code></pre>
    </figure>;
    case "table": {
      const [head, ...rows] = node.children ?? [];
      const header = head?.kind === "table-head";
      return <table>
        <Show when={header}><thead><tr><For each={head?.children ?? []}>
          {(cell, index) => <th style={{ "text-align": alignment(node.alignments[index()]) }}><Markdown node={cell} /></th>}
        </For></tr></thead></Show>
        <tbody><For each={header ? rows : node.children ?? []}>{(row) =>
          <tr><For each={row.children ?? []}>{(cell, index) =>
            <td style={{ "text-align": alignment(node.alignments[index()]) }}><Markdown node={cell} /></td>
          }</For></tr>
        }</For></tbody>
      </table>;
    }
    case "table-head": case "table-row": case "table-cell": return children();
    case "emphasis": return <em>{children()}</em>;
    case "strong": return <strong>{children()}</strong>;
    case "strikethrough": return <s>{children()}</s>;
    case "link": return <span class="file-preview__link" title={node.url ?? undefined}>{children()}</span>;
    case "text": return node.text;
    case "code": return <code>{node.text}</code>;
    case "break": return <br />;
    case "rule": return <hr />;
  }
}

const headings = ["h1", "h2", "h3", "h4", "h5", "h6"] as const;
function alignment(value: string | undefined): "left" | "center" | "right" {
  return value === "center" || value === "right" ? value : "left";
}

interface RichPreviewProps {
  kind: RichKind;
  path: string | null;
  controller: FilePreviewController;
  prefix: string;
  focusable?: boolean;
  navigationSlot?: HTMLElement;
  fallback: (message: string | null) => void;
}

export function RichPreview(props: RichPreviewProps) {
  if (props.kind === "pdf") {
    return <Show when={props.path} keyed>{(_path) => <PdfPreview controller={props.controller}
      prefix={props.prefix} navigationSlot={props.navigationSlot} focusable={props.focusable} fallback={props.fallback} />}</Show>;
  }
  return <TextDocumentPreview {...props} />;
}

function KeyValueItemRow(props: { item: KeyValueItem }): JSX.Element {
  if (props.item.kind === "comment") {
    return <p class="reader-kv__comment"># {props.item.text}</p>;
  }
  const entry = props.item;
  const valueClass = `reader-kv__value reader-kv__value--${entry.value_kind}`;
  return (
    <>
      <span class="reader-kv__key">{entry.key}</span>
      <span class={valueClass}>{entry.value || "(empty)"}</span>
    </>
  );
}

function KeyValueView(props: { preview: KeyValuePreview; prefix: string }): JSX.Element {
  return (
    <div class="reader-kv" data-testid={`${props.prefix}-key-value`}>
      <For each={props.preview.sections}>
        {(section) => (
          <section class="reader-kv__section">
            <Show when={section.title}>
              {(title) => <h3 class="reader-kv__heading">[{title()}]</h3>}
            </Show>
            <For each={section.items}>{(item) => <KeyValueItemRow item={item} />}</For>
          </section>
        )}
      </For>
    </div>
  );
}

function FormattedTextView(props: { preview: FormattedTextPreview; prefix: string }): JSX.Element {
  const rows = () =>
    segmentWindowLines(
      props.preview.lines.map((text, index) => ({
        line_index: index,
        byte_offset: 0,
        text,
      })),
      props.preview.spans,
    );
  return (
    <div class="reader-formatted" data-testid={`${props.prefix}-formatted`}>
      <For each={rows()}>
        {(row) => (
          <div class="reader-formatted__row">
            <span class="reader-formatted__line-no">{row.lineIndex + 1}</span>
            <span class="reader-formatted__text">
              <For each={row.segments}>
                {(seg) => <span classList={segmentClasses(seg)}>{seg.text}</span>}
              </For>
            </span>
          </div>
        )}
      </For>
    </div>
  );
}

interface DocumentSetters {
  setRows: (v: TableWindow | undefined) => void;
  setBlocks: (v: MarkdownNode[] | undefined) => void;
  setKeyValue: (v: KeyValuePreview | undefined) => void;
  setFormatted: (v: FormattedTextPreview | undefined) => void;
  fallback: (message: string | null) => void;
}

const PREVIEW_LABELS = {
  markdown: "Markdown",
  "key-value": "Key-value",
  "formatted-text": "Formatted",
} as const;

async function fetchDocumentPreview(
  query: PreviewQueryFn,
  source: FilePreviewController["source"],
  kind: keyof typeof PREVIEW_LABELS,
  isCancelled: () => boolean,
  setters: DocumentSetters,
): Promise<void> {
  const result = await query({ ViewerDocumentPreview: { target: source, kind } });
  if (isCancelled()) return;
  if (!("ViewerDocumentPreview" in result) || result.ViewerDocumentPreview.kind !== kind) {
    throw new Error(`Expected a ${PREVIEW_LABELS[kind]} preview`);
  }
  const doc = result.ViewerDocumentPreview;
  if (doc.kind === "markdown") {
    if (doc.preview.status === "raw-text") setters.fallback(`Markdown preview unavailable (${doc.preview.value})`);
    else setters.setBlocks(doc.preview.value.blocks);
  } else if (doc.kind === "key-value") {
    if (doc.preview.status === "raw-text") setters.fallback(`Key-value preview unavailable (${doc.preview.value})`);
    else setters.setKeyValue(doc.preview.value);
  } else if (doc.kind === "formatted-text") {
    if (doc.preview.status === "raw-text") setters.fallback(`Formatted preview unavailable (${doc.preview.value})`);
    else setters.setFormatted(doc.preview.value);
  }
}

function TextDocumentPreview(props: RichPreviewProps) {
  const { query, source } = props.controller;
  const [rows, setRows] = createSignal<TableWindow>();
  const [blocks, setBlocks] = createSignal<MarkdownNode[]>();
  const [keyValue, setKeyValue] = createSignal<KeyValuePreview>();
  const [formatted, setFormatted] = createSignal<FormattedTextPreview>();
  const [tablePosition, setTablePosition] = createSignal({ row: 0, col: 0 });
  const [pending, setPending] = createSignal(true);
  const activeKind = createMemo(() => props.kind);
  const activePath = createMemo(() => props.path);
  let scroller: HTMLDivElement | undefined;
  /** Paging back lands on the end of the earlier rows or columns. */
  let arrivedBy: PageDirection | undefined;

  createEffect(() => {
    const kind = activeKind();
    void activePath();
    const position = kind === "table" ? tablePosition() : undefined;
    // Taken by this load alone: another file must open at its start.
    const from = arrivedBy;
    arrivedBy = undefined;
    let cancelled = false;
    onCleanup(() => {
      cancelled = true;
    });
    setRows(undefined);
    setBlocks(undefined);
    setKeyValue(undefined);
    setFormatted(undefined);
    setPending(true);
    const failed = (error: unknown) => {
      if (!cancelled) props.fallback(error instanceof Error ? error.message : String(error));
    };
    const setters: DocumentSetters = {
      setRows,
      setBlocks,
      setKeyValue,
      setFormatted,
      fallback: props.fallback,
    };
    async function load() {
      if (position) {
        const result = await readRichTable(query, source, position.row, position.col, () => !cancelled);
        if (cancelled || !result) return;
        if (result.status === "raw-text") props.fallback(`Table preview unavailable (${result.value})`);
        else {
          setRows(result.value);
          if (scroller && from === "up") scroller.scrollTop = scroller.scrollHeight;
          if (scroller && from === "left") scroller.scrollLeft = scroller.scrollWidth;
        }
      } else if (kind === "markdown" || kind === "key-value" || kind === "formatted-text") {
        await fetchDocumentPreview(query, source, kind, () => cancelled, setters);
      }
      if (!cancelled) setPending(false);
    }
    void load().catch(failed);
  });

  function goToRow(event: SubmitEvent) {
    event.preventDefault();
    const input = (event.currentTarget as HTMLFormElement).elements.namedItem("number") as HTMLInputElement;
    const value = input.valueAsNumber;
    if (!Number.isSafeInteger(value) || value < 1) return;
    setTablePosition({ row: value - 1, col: tablePosition().col });
  }

  function pageTable(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    const table = rows();
    if (table == null || pending()) return;
    const direction = pageBeyondEdge(event, event.currentTarget);
    if (direction == null) return;
    const { row_offset: row, column_offset: col } = table;
    let next: { row: number; col: number };
    if (direction === "up" && row > 0) next = { row: Math.max(0, row - TABLE_ROWS), col };
    else if (direction === "down" && !table.exhausted) next = { row: row + table.rows.length, col };
    else if (direction === "left" && col > 0) next = { row, col: Math.max(0, col - TABLE_COLUMNS) };
    else if (direction === "right" && col + TABLE_COLUMNS < table.total_columns) next = { row, col: col + TABLE_COLUMNS };
    else return;
    arrivedBy = direction;
    setTablePosition(next);
    event.preventDefault();
    event.stopPropagation();
  }

  return <>
    <Show when={props.kind === "table" && rows()}>
      {(table) => <ReaderNavigation label="Table navigation" slot={props.navigationSlot}>
        <div class="reader-navigation__axis">
          <StepButton label="Previous rows" previous disabled={pending() || table().row_offset === 0}
            action={() => setTablePosition({ row: Math.max(0, table().row_offset - TABLE_ROWS), col: table().column_offset })} />
          <form onSubmit={goToRow}><label>Row <input aria-label="Row" title="Go to row (Enter)" name="number"
            type="number" min="1" step="1" required value={table().row_offset + 1}
            onFocus={(event) => event.currentTarget.select()}
            onBlur={(event) => { event.currentTarget.value = String(table().row_offset + 1); }} /></label></form>
          <StepButton label="Next rows" disabled={pending() || table().exhausted}
            action={() => setTablePosition({ row: table().row_offset + table().rows.length, col: table().column_offset })} />
        </div>
        <div class="reader-navigation__axis">
          <StepButton label="Previous columns" previous disabled={pending() || table().column_offset === 0}
            action={() => setTablePosition({ row: table().row_offset, col: Math.max(0, table().column_offset - TABLE_COLUMNS) })} />
          <span>Cols {table().column_offset + 1}–{Math.min(table().column_offset + TABLE_COLUMNS, table().total_columns)}</span>
          <StepButton label="Next columns" disabled={pending() || table().column_offset + TABLE_COLUMNS >= table().total_columns}
            action={() => setTablePosition({ row: table().row_offset, col: table().column_offset + TABLE_COLUMNS })} />
        </div>
      </ReaderNavigation>}
    </Show>
    <div class="file-preview__scroller file-preview__rich" data-testid={`${props.prefix}-scroller`}
      ref={scroller} onKeyDown={pageTable}
      data-preview-body tabindex={props.focusable ? 0 : undefined} aria-busy={pending()}>
      <Show when={pending()}><p role="status">Loading preview...</p></Show>
      <Show when={blocks()}>
        {(nodes) => <article data-testid={`${props.prefix}-markdown`}><For each={nodes()}>{(node) => <Markdown node={node} />}</For></article>}
      </Show>
      <Show when={keyValue()}>
        {(kv) => <KeyValueView preview={kv()} prefix={props.prefix} />}
      </Show>
      <Show when={formatted()}>
        {(fmt) => <FormattedTextView preview={fmt()} prefix={props.prefix} />}
      </Show>
      <Show when={rows()?.rows.length === 0}><p>No rows in this window.</p></Show>
      <Show when={rows()}>
        {(table) => <table class="reader-table" data-testid={`${props.prefix}-table`}>
          <thead><tr>
            <th class="reader-table__index" scope="col" aria-label="Row number">#</th>
            <For each={table().header ?? Array.from(
              { length: Math.min(TABLE_COLUMNS, Math.max(0, table().total_columns - table().column_offset)) },
              (_, i) => `Column ${table().column_offset + i + 1}`,
            )}>{(cell) => <th scope="col">{cell}</th>}</For>
          </tr></thead>
          <tbody><For each={table().rows}>{(row, index) => <tr>
            <th class="reader-table__index" scope="row">{table().row_offset + index() + 1}</th>
            <For each={row}>{(cell) => <td classList={{ "reader-table__number": /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/.test(cell) }}>{cell}</td>}</For>
          </tr>}</For></tbody>
        </table>}
      </Show>
    </div>
  </>;
}
