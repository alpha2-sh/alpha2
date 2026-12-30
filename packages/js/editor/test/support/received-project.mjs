const listAt = (place, value) =>
  place
    .slice(1)
    .split("/")
    .reduce((inner, name) => inner[name], value);

export class ReceivedProject {
  #parts = new Map();
  project = null;

  take({ update, text }) {
    if (text !== undefined) {
      this.#parts.clear();
      this.project = JSON.parse(text);
    } else {
      for (const part of update.parts) this.#parts.set(part.key, part);
      this.project = this.#whole(update.project, update.leftOut);
    }
    return this.project;
  }

  #whole(json, leftOut = "[]") {
    const value = JSON.parse(json);
    for (const { place, index, key } of JSON.parse(leftOut)) {
      const part = this.#parts.get(key);
      listAt(place, value).splice(
        index,
        0,
        this.#whole(part.json, part.leftOut),
      );
    }
    return value;
  }
}
