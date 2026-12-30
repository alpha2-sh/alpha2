import { ProjectCutter, projectJson } from "alpha2/project-parts";
import { wasmTrapCode } from "alpha2/worker-error";

export class ProjectLoads {
  #registry;
  #cutter = new ProjectCutter();
  #counts = {
    projectLoads: 0,
    projectFullLoads: 0,
    projectBytesSerialized: 0,
    projectBytesSent: 0,
    projectPartsSent: 0,
    projectPartsReused: 0,
    lastProjectLoadMs: 0,
  };

  constructor(registry) {
    this.#registry = registry;
  }

  get counts() {
    return { ...this.#counts };
  }

  load(project, text) {
    const started = performance.now();
    this.#counts.projectLoads += 1;
    if (text !== undefined || !this.#loadParts(project))
      this.#loadWhole(text ?? projectJson(project));
    this.#counts.lastProjectLoadMs = performance.now() - started;
  }

  #loadParts(project) {
    const cut = this.#cutter.cut(project);
    const { parts } = cut.update;
    this.#counts.projectBytesSerialized += cut.serialized;
    this.#counts.projectBytesSent += cut.sent;
    this.#counts.projectPartsSent += parts.length;
    this.#counts.projectPartsReused += cut.keys.size - parts.length;
    try {
      this.#registry.syncProject(cut.update);
    } catch (error) {
      if (wasmTrapCode(error) !== undefined) throw error;
      return false;
    }
    this.#cutter.accepted(cut);
    return true;
  }

  #loadWhole(text) {
    this.#counts.projectFullLoads += 1;
    this.#counts.projectBytesSent += text.length;
    this.#registry.loadProject(text);
    this.#cutter.forget();
  }
}
