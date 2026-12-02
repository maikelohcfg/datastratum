import type { IndexPlanNode } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import "./index-proposal.css";

export function IndexPlan({plan}: {plan: IndexPlanNode[]}) {
  return <table className="idx-plan"><thead><tr><th scope="col">Plan node</th><th scope="col">Est. rows</th><th scope="col">Total cost</th></tr></thead>
    <tbody>{plan.map((n, i) => <tr key={i} className={n.node === "Sort" ? "idx-sort" : undefined}>
      <td style={{paddingInlineStart: 12 + Math.min(7,n.depth)*9}}>{catalogText(n.node).text}</td><td>{n.rows}</td><td>{n.cost}</td></tr>)}</tbody></table>;
}
