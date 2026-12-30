/**
 * Hands a project to an engine that keeps what it was handed before, so an edit serializes and
 * sends only what it changed. An element is a part only when it is deep-frozen, as an editor
 * session's documents are; the same object then always has the same content.
 */

import type { Project } from "./project.js";
import { sealed } from "./project/primitives.js";

/** One list element a text leaves out. */
export interface LeftOutPart {
  /**
   * The list, as a JSON pointer from the text that leaves the element out: `/sources`,
   * `/effect_resources`, `/compositions`, `/data` or `/timeline/tracks/<n>/clips` in a project,
   * `/nodes` in a composition, `/generator/items` in a source, `/op/generator/items` in a
   * composition node, and `/items` in a shape group.
   */
  readonly place: string;
  /** Index in the complete list; ascending within one list. */
  readonly index: number;
  /** The {@link ProjectPart} that is the element. */
  readonly key: number;
}

/** One element left out of a project. */
export interface ProjectPart {
  /** Stands for this content at a receiver until a project without it is accepted. */
  readonly key: number;
  readonly json: string;
  /** JSON of the `LeftOutPart` list of what `json` leaves out itself. */
  readonly leftOut?: string;
}

/** A project for a receiver that holds some of its parts, such as `syncProject`. */
export interface ProjectUpdate {
  /** The project's JSON without its parts. */
  readonly project: string;
  /** JSON of the `LeftOutPart` list of what `project` leaves out. */
  readonly leftOut: string;
  /** The parts the receiver lacks. */
  readonly parts: readonly ProjectPart[];
}

/** What {@link ProjectCutter.cut} made of a project. */
export interface ProjectCut {
  readonly update: ProjectUpdate;
  /** The keys of every part of the project, sent or not. */
  readonly keys: ReadonlySet<number>;
  /** Characters of JSON written for it; text already written for an unchanged object is reused. */
  readonly serialized: number;
  /** Characters of JSON in {@link update}. */
  readonly sent: number;
}

/**
 * Shortest JSON, in characters, an element is sent as a part from. Shape items and composition
 * nodes are parts of their own only in an element of 32 times that.
 */
export const SMALLEST_PART = 512;

const SMALLEST_PARTS_WORTH_DIVIDING = 32;

interface Piece {
  readonly length: number;
  key?: number;
}

interface Leaf extends Piece {
  readonly json: string;
}

interface Branch extends Piece {
  readonly head: string;
  readonly place: string;
  readonly elements: readonly Written[];
  readonly tail: string;
}

type Written = Leaf | Branch;

interface Kind {
  readonly path: readonly string[];
  readonly of: Kind;
}

const SHAPE: Kind = {
  path: ["items"],
  get of() {
    return SHAPE;
  },
};
const SOURCE: Kind = { path: ["generator", "items"], of: SHAPE };
const NODE: Kind = { path: ["op", "generator", "items"], of: SHAPE };
const COMPOSITION: Kind = { path: ["nodes"], of: NODE };

const LISTS: ReadonlyMap<string, Kind | undefined> = new Map([
  ["sources", SOURCE],
  ["effect_resources", undefined],
  ["compositions", COMPOSITION],
  ["data", undefined],
]);

const written = new WeakMap<object, Written>();
let lastKey = 0;

const wholeJson = (text: Written): string =>
  "json" in text
    ? text.json
    : `${text.head}[${text.elements.map(wholeJson).join(",")}]${text.tail}`;

class Writer {
  serialized = 0;
  readonly keys = new Set<number>();
  readonly parts: ProjectPart[] = [];
  readonly leftOut: LeftOutPart[] = [];
  readonly #smallestPart: number;
  readonly #held: ReadonlySet<number>;

  constructor(smallestPart: number, held: ReadonlySet<number>) {
    this.#smallestPart = smallestPart;
    this.#held = held;
  }

  project(project: object): string {
    return this.#object(project, (name, value) => {
      if (LISTS.has(name) && Array.isArray(value))
        return this.#list(`/${name}`, value, LISTS.get(name));
      return name === "timeline" && isObject(value)
        ? this.#object(value, (name, tracks) =>
            name === "tracks" && Array.isArray(tracks)
              ? `[${tracks.map((track, index) => this.#track(track, index)).join(",")}]`
              : undefined,
          )
        : undefined;
    });
  }

  #track(track: unknown, index: number): string {
    return isObject(track)
      ? this.#object(track, (name, clips) =>
          name === "clips" && Array.isArray(clips)
            ? this.#list(`/timeline/tracks/${index}/clips`, clips)
            : undefined,
        )
      : (this.#json(track) ?? "null");
  }

  #object(
    object: object,
    special: (name: string, value: unknown) => string | undefined,
  ): string {
    return `{${this.#members(Object.entries(object), special).join(",")}}`;
  }

  #members(
    entries: readonly (readonly [string, unknown])[],
    special?: (name: string, value: unknown) => string | undefined,
  ): string[] {
    const members: string[] = [];
    for (const [name, value] of entries) {
      const json = special?.(name, value) ?? this.#json(value);
      if (json !== undefined) members.push(`${JSON.stringify(name)}:${json}`);
    }
    return members;
  }

  #list(place: string, elements: readonly unknown[], of?: Kind): string {
    const texts = elements.map((element) => this.#element(element, of));
    return this.#cut(place, texts, this.leftOut, (index) =>
      written.has(elements[index] as object),
    );
  }

  #cut(
    place: string,
    elements: readonly Written[],
    leftOut: LeftOutPart[],
    immutable: (index: number) => boolean = () => true,
  ): string {
    const inline: string[] = [];
    elements.forEach((element, index) => {
      if (element.length >= this.#smallestPart && immutable(index))
        leftOut.push({ place, index, key: this.#part(element) });
      else inline.push(wholeJson(element));
    });
    return `[${inline.join(",")}]`;
  }

  #part(text: Written): number {
    const key = (text.key ??= ++lastKey);
    if (this.keys.has(key)) return key;
    this.keys.add(key);
    const divided =
      !("json" in text) &&
      text.length >= SMALLEST_PARTS_WORTH_DIVIDING * this.#smallestPart;
    if (this.#held.has(key)) {
      if (divided)
        for (const element of text.elements)
          if (element.length >= this.#smallestPart) this.#part(element);
    } else if (!divided) this.parts.push({ key, json: wholeJson(text) });
    else {
      const leftOut: LeftOutPart[] = [];
      const list = this.#cut(text.place, text.elements, leftOut);
      const json = `${text.head}${list}${text.tail}`;
      this.parts.push(
        leftOut.length
          ? { key, json, leftOut: JSON.stringify(leftOut) }
          : { key, json },
      );
    }
    return key;
  }

  #element(value: unknown, of?: Kind): Written {
    const known = isObject(value) ? written.get(value) : undefined;
    if (known) return known;
    const text = (of && this.#branch(value, of)) ?? this.#leaf(value);
    if (isObject(value) && sealed(value)) written.set(value, text);
    return text;
  }

  #json(value: unknown): string | undefined {
    const known = isObject(value) ? written.get(value) : undefined;
    if (known) return wholeJson(known);
    const json = JSON.stringify(value) as string | undefined;
    if (json === undefined) return undefined;
    this.serialized += json.length;
    if (isObject(value) && sealed(value))
      written.set(value, { json, length: json.length });
    return json;
  }

  #leaf(value: unknown): Leaf {
    const json = (JSON.stringify(value) as string | undefined) ?? "null";
    this.serialized += json.length;
    return { json, length: json.length };
  }

  #branch(value: unknown, { path, of }: Kind): Branch | undefined {
    const around = this.#around(value, path);
    if (!around) return undefined;
    const { head, list, tail } = around;
    const elements = list.map((element) => this.#element(element, of));
    let length = head.length + tail.length + 2 + Math.max(0, list.length - 1);
    for (const element of elements) length += element.length;
    const place = `/${path.join("/")}`;
    return { length, head, place, elements, tail };
  }

  #around(
    value: unknown,
    [name, ...rest]: readonly string[],
  ): { head: string; list: readonly unknown[]; tail: string } | undefined {
    if (name === undefined)
      return Array.isArray(value)
        ? { head: "", list: value, tail: "" }
        : undefined;
    if (!isObject(value) || Array.isArray(value)) return undefined;
    const members = Object.entries(value);
    const at = members.findIndex(([member]) => member === name);
    const inner = at < 0 ? undefined : this.#around(members[at][1], rest);
    if (!inner) return undefined;
    const before = this.#members(members.slice(0, at));
    const after = this.#members(members.slice(at + 1));
    return {
      head: `{${[...before, `${JSON.stringify(name)}:${inner.head}`].join(",")}`,
      list: inner.list,
      tail: `${[inner.tail, ...after].join(",")}}`,
    };
  }
}

const isObject = (value: unknown): value is object =>
  typeof value === "object" && value !== null;

/** `JSON.stringify(project)`, reusing the text already written for frozen parts of it. */
export function projectJson(project: Project): string {
  return new Writer(Infinity, new Set()).project(project);
}

/**
 * Cuts projects for one receiver, which must take updates from this cutter only: the keys it was
 * sent are what later updates leave out.
 */
export class ProjectCutter {
  readonly #smallestPart: number;
  #held: ReadonlySet<number> = new Set();

  /** @param smallestPart See {@link SMALLEST_PART}, the default. */
  constructor(smallestPart: number = SMALLEST_PART) {
    this.#smallestPart = smallestPart;
  }

  /** `project` for the receiver, with the parts it lacks. */
  cut(project: Project): ProjectCut {
    const writer = new Writer(this.#smallestPart, this.#held);
    const skeleton = writer.project(project);
    const leftOut = JSON.stringify(writer.leftOut);
    let sent = skeleton.length + leftOut.length;
    for (const part of writer.parts)
      sent += part.json.length + (part.leftOut?.length ?? 0);
    return {
      update: { project: skeleton, leftOut, parts: writer.parts },
      keys: writer.keys,
      serialized: writer.serialized,
      sent,
    };
  }

  /** The receiver loaded `cut`; it now holds that project's parts and no others. */
  accepted(cut: ProjectCut): void {
    this.#held = cut.keys;
  }

  /** The receiver holds nothing: it is new, or loaded a project another way. */
  forget(): void {
    this.#held = new Set();
  }
}
