import type {
  DiagramObjectRef, MovementEndpoint, MovementEndpointId, MovementHistory, MovementMode, MovementObjects, MovementReceipt,
  MovementRequest, MovementReview,
} from "../../../packages/contracts/src/index";
import { invoke } from "./native";
import { nativeMessage } from "./sql-native";

export const movement = {
  endpoints: () => invoke<MovementEndpoint[]>("data_movement_endpoints"),
  objects: (endpoint: MovementEndpointId, after: DiagramObjectRef | null) =>
    invoke<MovementObjects>("data_movement_objects", { endpoint, after }),
  review: (request: MovementRequest) => invoke<MovementReview>("data_movement_review", { request }),
  start: (reviewId: string) => invoke<MovementReceipt>("data_movement_start", { reviewId }),
  status: (reviewId: string) => invoke<MovementReceipt | null>("data_movement_status", { reviewId }),
  verify: (reviewId: string, destination: MovementEndpointId) =>
    invoke<MovementReceipt>("data_movement_verify", { reviewId, destination }),
  stop: (reviewId: string) => invoke<MovementReceipt>("data_movement_stop", { reviewId }),
  history: (mode: MovementMode) => invoke<MovementHistory[]>("data_movement_history", { mode }),
};

export function movementError(reason: unknown) {
  // Qualified identifiers and measured sizes can precede the operator's next step.
  return nativeMessage(reason, "The desktop could not confirm this data movement request.", 4096);
}
