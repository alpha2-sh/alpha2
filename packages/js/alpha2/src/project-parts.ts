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

/** Shortest JSON, in characters, an element is sent as a part from. */
export const SMALLEST_PART = 4_096;

interface Written {
  readonly json: string;
  key?: number;
}

const written = new WeakMap<object, Written>();
let lastKey = 0;

const LISTS: ReadonlySet<string> = new Set([
  "sources",
  "effect_resources",
  "compositions",
  "data",
]);

class Writer {
  serialized = 0;
  readonly leftOut: LeftOutPart[] = [];
  readonly parts = new Map<number, string>();
  readonly #smallestPart: number;

  constructor(smallestPart: number) {
    this.#smallestPart = smallestPart;
  }

  project(project: object): string {
    return this.#members(project, (name, value) => {
      if (LISTS.has(name) && Array.isArray(value))
        return this.#list(`/${name}`, value);
      return name === "timeline" && isObject(value)
        ? this.#members(value, (name, tracks) =>
            name === "tracks" && Array.isArray(tracks)
              ? `[${tracks.map((track, index) => this.#track(track, index)).join(",")}]`
              : undefined,
          )
        : undefined;
    });
  }

  #track(track: unknown, index: number): string {
    return isObject(track)
      ? this.#members(track, (name, clips) =>
          name === "clips" && Array.isArray(clips)
            ? this.#list(`/timeline/tracks/${index}/clips`, clips)
            : undefined,
        )
      : (this.#value(track)?.json ?? "null");
  }

  #members(
    object: object,
    special: (name: string, value: unknown) => string | undefined,
  ): string {
    const members: string[] = [];
    for (const [name, value] of Object.entries(object)) {
      const json = special(name, value) ?? this.#value(value)?.json;
      if (json !== undefined) members.push(`${JSON.stringify(name)}:${json}`);
    }
    return `{${members.join(",")}}`;
  }

  #list(place: string, elements: readonly unknown[]): string {
    const inline: string[] = [];
    for (let index = 0; index < elements.length; index++) {
      const element = this.#value(elements[index]);
      if (
        element === undefined ||
        element.json.length < this.#smallestPart ||
        !written.has(elements[index] as object)
      ) {
        inline.push(element?.json ?? "null");
        continue;
      }
      const key = (element.key ??= ++lastKey);
      this.leftOut.push({ place, index, key });
      this.parts.set(key, element.json);
    }
    return `[${inline.join(",")}]`;
  }

  #value(value: unknown): Written | undefined {
    const known = isObject(value) ? written.get(value) : undefined;
    if (known) return known;
    const json = JSON.stringify(value) as string | undefined;
    if (json === undefined) return undefined;
    this.serialized += json.length;
    const text: Written = { json };
    if (isObject(value) && sealed(value)) written.set(value, text);
    return text;
  }
}

const isObject = (value: unknown): value is object =>
  typeof value === "object" && value !== null;

/** `JSON.stringify(project)`, reusing the text already written for frozen parts of it. */
export function projectJson(project: Project): string {
  return new Writer(Infinity).project(project);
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
    const writer = new Writer(this.#smallestPart);
    const skeleton = writer.project(project);
    const leftOut = JSON.stringify(writer.leftOut);
    const parts: ProjectPart[] = [];
    let sent = skeleton.length + leftOut.length;
    for (const [key, json] of writer.parts) {
      if (this.#held.has(key)) continue;
      parts.push({ key, json });
      sent += json.length;
    }
    return {
      update: { project: skeleton, leftOut, parts },
      keys: new Set(writer.parts.keys()),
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
