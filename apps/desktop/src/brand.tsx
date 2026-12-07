import launcherIcon from "./brand/datastratum-icon.svg";

export function RailBrand() {
  return <div className="brand" title="DataStratum" aria-hidden="true"><span className="brand-mark" /></div>;
}

export function WorkbenchOpening({ message = "Opening workbench…" }: { message?: string }) {
  return <div className="empty-workspace brand-launch" role="status">
    <img src={launcherIcon} alt="" width="40" height="40" />
    {message}
  </div>;
}
