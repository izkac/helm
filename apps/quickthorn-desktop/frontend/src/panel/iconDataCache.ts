/** Conservative retained-string charge: UTF-16 plus fixed entry bookkeeping.
 * This is a policy budget, not a measurement of JS heap or decoded textures. */
export const ICON_DATA_BYTES = 2 * 1024 * 1024;
export const iconStringBytes = (value: string | null | undefined): number => 2 * (value?.length ?? 0);

/** Small LRU used by the shared delivery store, pane cache and visible artwork.
 * Values must be replaced through set(), not mutated behind the byte counter. */
export class IconDataCache<T> {
  readonly #entries = new Map<string, { value: T; bytes: number }>();
  #bytes = 0;
  constructor(
    readonly limit: number,
    readonly valueBytes: (value: T) => number,
    readonly byteLimit = ICON_DATA_BYTES,
  ) {}
  has(key: string): boolean { return this.#entries.has(key); }
  get(key: string): T | undefined {
    const entry = this.#entries.get(key);
    if (!entry) return undefined;
    this.#entries.delete(key);
    this.#entries.set(key, entry);
    return entry.value;
  }
  set(key: string, value: T): boolean {
    const prior = this.#entries.get(key);
    if (prior) { this.#bytes -= prior.bytes; this.#entries.delete(key); }
    const bytes = 64 + iconStringBytes(key) + this.valueBytes(value);
    if (bytes > this.byteLimit) return false;
    while (this.#entries.size >= this.limit || this.#bytes + bytes > this.byteLimit) {
      const oldest = this.#entries.entries().next().value;
      if (!oldest) break;
      this.#bytes -= oldest[1].bytes;
      this.#entries.delete(oldest[0]);
    }
    this.#entries.set(key, { value, bytes });
    this.#bytes += bytes;
    return true;
  }
  snapshot(): Map<string, T> {
    return new Map([...this.#entries].map(([key, entry]) => [key, entry.value]));
  }
  clear(): void { this.#entries.clear(); this.#bytes = 0; }
}
