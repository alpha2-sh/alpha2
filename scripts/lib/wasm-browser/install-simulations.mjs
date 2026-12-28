import { installSimulations } from "./safari-sim.mjs";

const names = new URL(globalThis.location.href).searchParams.get("sim");
if (names) installSimulations(names.split(","));
