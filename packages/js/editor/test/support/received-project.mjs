export class ReceivedProject {
  #held = new Map();
  project = null;

  take({ update, text }) {
    if (text !== undefined) {
      this.#held = new Map();
      this.project = JSON.parse(text);
      return this.project;
    }
    const sent = new Map(update.parts.map(({ key, json }) => [key, json]));
    const held = new Map();
    const project = JSON.parse(update.project);
    for (const { place, index, key } of JSON.parse(update.leftOut)) {
      const json = sent.get(key) ?? this.#held.get(key);
      if (json === undefined) return null;
      held.set(key, json);
      place
        .slice(1)
        .split("/")
        .reduce((value, name) => value[name], project)
        .splice(index, 0, JSON.parse(json));
    }
    this.#held = held;
    this.project = project;
    return project;
  }
}
