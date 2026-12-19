import type { Project } from "../generated/project-schema.js";

/**
 * End of `project`'s program in ticks: the last clip, cue or timeline-anchored word a caption
 * track shows, or 0 when nothing is shown. Mirrors the end of `Project::extent`.
 */
export function projectEnd(project: Project): number {
  let end = 0;
  for (const track of project.timeline.tracks) {
    for (const clip of track.clips ?? [])
      end = Math.max(end, clip.timeline_range.end);
    for (const cue of track.captions?.cues ?? [])
      end = Math.max(end, cue.timeline_range.end);
    const from = track.captions?.from_words;
    const set = from && project.data?.find((data) => data.id === from.data);
    if (set?.kind === "words" && set.anchor.type === "timeline")
      for (const word of set.words) end = Math.max(end, word.end);
  }
  return end;
}
