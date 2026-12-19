import { projectEnd } from "alpha2/project";

/**
 * @param {import("alpha2/project").Project | null | undefined} project
 * @returns {boolean}
 */
export function hasContent(project) {
  return project != null && projectEnd(project) > 0;
}
