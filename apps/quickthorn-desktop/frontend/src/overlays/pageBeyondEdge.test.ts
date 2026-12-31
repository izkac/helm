import { expect, it } from "vitest";
import { pageBeyondEdge } from "./pageBeyondEdge";

const at = (scrollTop: number, scrollLeft = 0) =>
  ({ scrollTop, scrollLeft, clientHeight: 100, clientWidth: 100, scrollHeight: 300, scrollWidth: 200 }) as HTMLElement;
const key = (name: string, extra = {}) => ({ key: name, ...extra }) as KeyboardEvent;

it("scrolls inside the slice first and asks for the next one only at its edge", () => {
  expect(pageBeyondEdge(key("PageDown"), at(0))).toBeNull();
  expect(pageBeyondEdge(key("PageDown"), at(200))).toBe("down");
  expect(pageBeyondEdge(key("PageUp"), at(200))).toBeNull();
  expect(pageBeyondEdge(key("PageUp"), at(0))).toBe("up");
  expect(pageBeyondEdge(key("ArrowRight"), at(0, 50))).toBeNull();
  expect(pageBeyondEdge(key("ArrowRight"), at(0, 100))).toBe("right");
  expect(pageBeyondEdge(key("ArrowLeft"), at(0, 0))).toBe("left");
});

it("stops a held key at the edge and ignores other keys and modifiers", () => {
  expect(pageBeyondEdge(key("PageDown", { repeat: true }), at(200))).toBeNull();
  expect(pageBeyondEdge(key("PageDown", { ctrlKey: true }), at(200))).toBeNull();
  expect(pageBeyondEdge(key("ArrowDown"), at(200))).toBeNull();
});
