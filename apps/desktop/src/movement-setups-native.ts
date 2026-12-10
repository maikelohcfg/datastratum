import type {
  MovementEndpointId, MovementSetupDraft, MovementSetupSummary,
} from "../../../packages/contracts/src/index";
import { invoke } from "./native";

export const movementSetups = {
  list: () => invoke<MovementSetupSummary[]>("data_movement_setups_list"),
  save: (reviewId: string, name: string, replacing?: MovementSetupSummary) =>
    invoke<MovementSetupSummary>("data_movement_setups_save", {
      reviewId, name, ...(replacing ? { setupId: replacing.id, setupRevision: replacing.revision } : {}),
    }),
  load: (setupId: string, source: MovementEndpointId, destination: MovementEndpointId) =>
    invoke<MovementSetupDraft>("data_movement_setups_load", { setupId, source, destination }),
  remove: (setup: MovementSetupSummary) => invoke<void>("data_movement_setups_remove", { setupId: setup.id, setupRevision: setup.revision }),
};
