import type { DiagramChange, DiagramObject, DiagramPage, DiagramSchemaOutcome, DiagramSchemaPending, DiagramSchemaReview, LiveDiagram, LiveDiagramTarget } from "../../../packages/contracts/src/index";
import { invoke } from "./native";

export function liveDiagram(source: LiveDiagramTarget, page: DiagramPage) {
  return source.engine === "sqlserver"
    ? invoke<LiveDiagram>("sqlserver_live_diagram", { sessionId: source.sessionId, page })
    : invoke<LiveDiagram>("live_diagram_read", { source, page });
}

export const diagramSchema = {
  review: (source: LiveDiagramTarget, change: DiagramChange, expected: DiagramObject[]) =>
    invoke<DiagramSchemaReview>(source.engine === "sqlserver" ? "sqlserver_diagram_schema_review" : "live_diagram_schema_review", { source, change, expected }),
  apply: (source: LiveDiagramTarget, reviewId: string) =>
    invoke<DiagramSchemaOutcome>(source.engine === "sqlserver" ? "sqlserver_diagram_schema_apply" : "live_diagram_schema_apply", { source, reviewId }),
  verify: (source: LiveDiagramTarget, reviewId: string) =>
    invoke<DiagramSchemaOutcome>(source.engine === "sqlserver" ? "sqlserver_diagram_schema_verify" : "live_diagram_schema_verify", { source, reviewId }),
  pending: (source: LiveDiagramTarget) =>
    invoke<DiagramSchemaPending | null>(source.engine === "sqlserver" ? "sqlserver_diagram_schema_pending" : "live_diagram_schema_pending", { source }),
};
