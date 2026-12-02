"""Sample the single packaged desktop and its WebKit processes in the isolated guest."""
import json
import os
from pathlib import Path
from threading import Event, Thread
import time


class ProcessMemory:
    def __init__(self, pid, destination):
        self.pid = pid
        self.destination = destination
        self.stop = Event()
        self.thread = Thread(target=self._sample, daemon=True)
        self.samples = []
        self.error = None

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, value, tb):
        self.stop.set()
        self.thread.join(timeout=5)
        if exc_type is not None:
            return
        if self.thread.is_alive() or self.error is not None:
            raise RuntimeError("Could not collect the desktop process memory") from self.error
        writing = [sample for sample in self.samples if sample["writing"]]
        if len(self.samples) < 2 or not writing or not any(s["webKit"] for s in writing):
            raise RuntimeError("The memory sampler did not observe the desktop and its WebKit processes")
        peak = max(self.samples, key=lambda s: s["rssKiB"])
        self.destination.write_text(json.dumps({
            "sampleCount": len(self.samples), "samplingIntervalMs": 250,
            "elapsedMs": round((self.samples[-1]["at"] - self.samples[0]["at"]) * 1000),
            "firstRssKiB": self.samples[0]["rssKiB"], "peakRssKiB": peak["rssKiB"],
            "peakAppRssKiB": max(s["appKiB"] for s in self.samples),
            "appAtGroupPeakKiB": peak["appKiB"], "processesAtPeak": peak["processes"],
            "webKitAtPeak": peak["webKit"], "writingSamples": len(writing),
            "peakRssWhileWritingKiB": max(s["rssKiB"] for s in writing),
            "guestLogicalCpus": len(os.sched_getaffinity(0)), "guestKernel": os.uname().release,
            "guestMemoryKiB": int(next(line.split()[1] for line in Path("/proc/meminfo").read_text().splitlines()
                                      if line.startswith("MemTotal:"))),
        }))

    def _sample(self):
        try:
            while not self.stop.is_set():
                started = time.monotonic()
                self._snapshot(started)
                self.stop.wait(max(0, 0.25 - (time.monotonic() - started)))
        except Exception as error:
            self.error = error

    def _snapshot(self, at, proportional=False):
        # The container has one WebView application. Include reparented WebKit
        # helpers, and exclude Xvfb, the accessibility services and the driver.
        processes = {}
        webkit = set()
        for entry in Path("/proc").iterdir():
            if not entry.name.isdecimal():
                continue
            try:
                status = dict(line.split(":", 1) for line in (entry / "status").read_text().splitlines() if ":" in line)
                if "VmRSS" not in status:
                    continue
                pid = int(entry.name)
                argv = (entry / "cmdline").read_bytes().split(b"\0", 3)[:3]
                names = {os.path.basename(arg) for arg in argv}
                if names.intersection({b"WebKitWebProcess", b"WebKitNetworkProcess", b"WebKitGPUProcess"}):
                    webkit.add(pid)
                processes[pid] = (int(status["PPid"]), int(status["VmRSS"].split()[0]))
            except (FileNotFoundError, ProcessLookupError, PermissionError):
                continue
        if self.pid not in processes:
            return
        members = {self.pid} | webkit
        while True:
            children = {pid for pid, (ppid, _) in processes.items() if ppid in members}
            if children <= members:
                break
            members.update(children)
        sample = {"at": at, "appKiB": processes[self.pid][1], "processes": len(members),
                  "webKit": len(webkit), "rssKiB": sum(processes[p][1] for p in members),
                  "writing": any(self.destination.parent.glob(".datastratum-*.partial"))}
        if proportional:
            pss = []
            for pid in members:
                try:
                    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
                        if line.startswith("Pss:"):
                            pss.append(int(line.split()[1]))
                            break
                except (FileNotFoundError, ProcessLookupError, PermissionError):
                    continue
            sample["pssProcesses"] = len(pss)
            sample["groupPssKiB"] = sum(pss) if len(pss) == len(members) else None
        self.samples.append(sample)
