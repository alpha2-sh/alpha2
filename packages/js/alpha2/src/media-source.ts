import {
  BlobSource,
  BufferSource,
  CustomSource,
  type Source,
} from "mediabunny";
import type { MediabunnyInput } from "./mediabunny.js";
import { isRangeReader } from "./media.js";

export function mediaSource(
  resource: MediabunnyInput,
  { cacheBytes }: { readonly cacheBytes?: number } = {},
): Source {
  const cache = cacheBytes === undefined ? {} : { maxCacheSize: cacheBytes };
  if (resource instanceof Blob)
    return new BlobSource(resource, {
      ...cache,
      useStreamReader: cacheBytes === undefined,
    });
  if (isRangeReader(resource))
    return new CustomSource({
      getSize: () => resource.size,
      read: (start, end) => resource.read(start, end),
      ...cache,
      prefetchProfile: resource.keepsBytes === true ? "fileSystem" : "network",
    });
  return new BufferSource(resource);
}
