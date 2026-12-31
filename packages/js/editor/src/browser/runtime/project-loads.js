import { ProjectCutter, projectJson } from "alpha2/project-parts";
import { wasmTrapCode } from "alpha2/worker-error";
import { drawnEffectResources } from "../../core/compositions.js";
import { hasContent } from "./content.js";

export class PartsRefused extends Error {
  constructor(cause) {
    super("The engine lacks parts of the project", { cause });
    this.name = "PartsRefused";
  }
}

export const drawnResourceIds = (project) => {
  const resources = project.effect_resources ?? [];
  if (!resources.length) return [];
  const drawn = drawnEffectResources(project);
  return resources.map(({ id }) => id).filter((id) => drawn.has(id));
};

export const projectFacts = (project) => {
  const { width, height, sample_rate } = project.settings;
  return {
    settings: { width, height, sample_rate },
    sources: project.sources.map(({ id, kind, has_audio }) => ({
      id,
      kind,
      has_audio,
    })),
    drawnResources: drawnResourceIds(project),
    hasContent: hasContent(project),
  };
};

export class ProjectHandovers {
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

  get counts() {
    return { ...this.#counts };
  }

  of(project) {
    this.#counts.projectLoads += 1;
    this.#counts.lastProjectLoadMs = 0;
    let cut = null;
    return {
      parts: () => {
        cut = this.#timed(() => this.#cutter.cut(project));
        const { parts } = cut.update;
        this.#counts.projectBytesSerialized += cut.serialized;
        this.#counts.projectBytesSent += cut.sent;
        this.#counts.projectPartsSent += parts.length;
        this.#counts.projectPartsReused += cut.keys.size - parts.length;
        return cut.update;
      },
      whole: () => {
        cut = null;
        const text = this.#timed(() => projectJson(project));
        this.#counts.projectFullLoads += 1;
        this.#counts.projectBytesSent += text.length;
        return text;
      },
      loaded: () => (cut ? this.#cutter.accepted(cut) : this.#cutter.forget()),
    };
  }

  #timed(write) {
    const started = performance.now();
    const written = write();
    this.#counts.lastProjectLoadMs += performance.now() - started;
    return written;
  }
}

export class ProjectLoads {
  #registry;
  #handovers = new ProjectHandovers();
  #received = null;
  #loadMs = 0;

  constructor(registry) {
    this.#registry = registry;
  }

  get counts() {
    const counts = this.#received ?? this.#handovers.counts;
    return {
      ...counts,
      lastProjectLoadMs: counts.lastProjectLoadMs + this.#loadMs,
    };
  }

  load(project) {
    this.#loadMs = 0;
    const handover = this.#handovers.of(project);
    try {
      this.#take({ update: handover.parts() });
    } catch (error) {
      if (!(error instanceof PartsRefused)) throw error;
      this.#take({ text: handover.whole() });
    }
    handover.loaded();
  }

  receive({ update, text, counts }) {
    this.#loadMs = 0;
    this.#received = counts;
    this.#take({ update, text });
  }

  #take({ update, text }) {
    const started = performance.now();
    try {
      if (update) this.#sync(update);
      else this.#registry.loadProject(text);
    } finally {
      this.#loadMs += performance.now() - started;
    }
  }

  #sync(update) {
    try {
      this.#registry.syncProject(update);
    } catch (error) {
      if (wasmTrapCode(error) !== undefined) throw error;
      throw new PartsRefused(error);
    }
  }
}
