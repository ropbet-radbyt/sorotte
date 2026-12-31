"""Summarize a Windows casting run, keeping CPU and GPU engine time separate."""
import json
import math
import statistics
import sys
from pathlib import Path


def quantile(values, q):
    return sorted(values)[math.ceil(q * len(values)) - 1] if values else None


def resources(samples, name):
    roles = {name + ".helper", name + ".mpv"}
    total = (samples[-1]["time"] - samples[0]["time"]) / 1000
    cpu = mpv = writes = 0
    engines = dict.fromkeys(["3D", "Copy", "VideoDecode", "VideoEncode"], 0)
    memory = []
    for row in samples:
        processes = [p for p in row["processes"].values() if p["role"] in roles]
        if len(processes) < 5 or not any(p["role"].endswith(".mpv") for p in processes):
            raise ValueError(f"Incomplete process tree for {name}")
        memory.append(sum(p["bytes"] for p in processes) / 2**20)
    for before, after in zip(samples, samples[1:]):
        for pid, p in after["processes"].items():
            prev = before["processes"].get(pid)
            if p["role"] not in roles or not prev:
                continue
            delta = (p["cpu"] - prev["cpu"]) / (1e7 * total)
            cpu += delta
            if p["role"].endswith(".mpv"):
                mpv += delta
            writes += (p["writes"] - prev["writes"]) / (2**20 * total)
            for engine in engines:
                if engine in prev["gpu"] and engine in p["gpu"]:
                    engines[engine] += (p["gpu"][engine] - prev["gpu"][engine]) / (1e5 * total)
    return dict(cores=cpu, mpvCores=mpv, privateMiB=statistics.mean(memory),
                peakMiB=max(memory), growthMiB=memory[-1]-memory[0], writesMiBs=writes, **engines)


def summarize(folder):
    report = json.loads((folder / "report.json").read_text())
    rows = report["rows"]
    elapsed = (rows[-1]["t"] - rows[0]["t"]) / 1000
    if elapsed < sum(p[1] for p in report["phases"]) - 1:
        raise ValueError("Incomplete measurement")
    raw = (folder / "resources.jsonl").read_text().splitlines()
    counters = [json.loads(s) for s in raw if s.endswith("}")]
    samples = [r for r in counters if 0 <= r["time"] - report["started"] <= rows[-1]["t"]]
    if len(samples) < 12:
        raise ValueError("Insufficient performance samples")
    summary = {}
    for i, name in enumerate(report["names"] + ["P"]):
        source = name == "P"
        data = [row["source"] if source else row["values"][i] for row in rows]
        first, last = data[0], data[-1]
        draws = [draw for v in data[1:] for draw in v["draws"]]
        gaps = [d[1] for d in draws]
        latencies = [d[0] for d in draws]
        if any(v["paused"] or v["state"] != "connected" for v in data):
            raise ValueError(f"Suspended stream {name}")
        if "attached" in folder.name:
            for phase, seconds, profiles in report["phases"]:
                final = [v for row,v in zip(rows, data)
                         if row["phase"] == phase and row["ms"] >= (seconds - 3) * 1000]
                height = 360 if name in profiles else 720
                if not final or not any(v["draws"] for v in final) or any(v["drawHeight"] != height for v in final):
                    raise ValueError(f"{name} mpv did not settle at {height}p in {phase}")
        record = resources(samples, name)
        record.update(drawFps=len(draws)/elapsed, busy=last["busy"] - first["busy"],
                      bgraMiBs=(last["bgra"] - first["bgra"])/(elapsed * 2**20),
                      medianMs=quantile(latencies,.5), p95Ms=quantile(latencies,.95),
                      p99Ms=quantile(latencies,.99), maxGap=max(gaps, default=None),
                      over250=sum(g >= 250 for g in gaps))
        if source:
            for mid in ("0", "2"):
                record["encoder"+mid] = (last["encoders"][mid]["frames"] -
                                         first["encoders"][mid]["frames"]) / elapsed
        else:
            record["busyLoss"] = sum(data[j]["busy"] - data[j-1]["busy"] for j in range(1,len(data))
                                     if "loss" in rows[j]["phase"])
            record.update(fps=(last["frames"] - first["frames"])/elapsed,
                          frozenMs=(last["frozen"] - first["frozen"])*1000,
                          concealedMs=(last["concealed"] - first["concealed"])/48,
                          audioSeconds=(last["samples"] - first["samples"])/48000,
                          loss=last["network"]["random"], overflow=last["network"]["overflow"])
            for height in (360, 720):
                intervals = [j for j in range(1,len(data)) if
                             data[j]["decoded"] == data[j-1]["decoded"] == height]
                duration = sum(rows[j]["t"] - rows[j-1]["t"] for j in intervals)/1000
                if duration:
                    record[f"fps{height}"] = sum(data[j]["frames"]-data[j-1]["frames"]
                                                 for j in intervals)/duration
                    record[f"draw{height}"] = sum(len(data[j]["draws"]) for j in intervals)/duration
            heights = [v["height"] for v in data]
            record["switches"] = sum(a != b for a,b in zip(heights, heights[1:]))
            if draws:
                record["mpvSwitches"] = sum(a["drawHeight"] != b["drawHeight"]
                                            for a,b in zip(data, data[1:]))
                if record["mpvSwitches"] != record["switches"]:
                    raise ValueError(f"Different decoder and mpv switch counts for {name}")
            for index, (phase, _, profiles) in enumerate(report["phases"]):
                limited = name in profiles
                if index and (name in report["phases"][index-1][2]) != limited:
                    expected = 360 if limited else 720
                    key = "drawHeight" if draws else "height"
                    seq = [(row["ms"],v[key]) for row,v in zip(rows,data) if row["phase"] == phase]
                    settled = 1 + max((j for j,(_,h) in enumerate(seq) if h != expected), default=-1)
                    record["downMs" if limited else "upMs"] = seq[settled][0] if settled < len(seq) else None
        summary[name] = {k:round(v,3) if isinstance(v,float) else v for k,v in record.items()}
    print(folder.name, len(samples), "process samples,", round(elapsed,1), "seconds")
    if all(r.get("machineDiskBytes") is not None for r in samples):
        seconds = (samples[-1]["time"] - samples[0]["time"]) / 1000
        disk = (samples[-1]["machineDiskBytes"] - samples[0]["machineDiskBytes"]) / 2**20
        print(f"Machine-wide physical writes {disk/seconds:.2f} MiB/s")
    print("ID   CPU   mpv    MiB    3D%   write    FPS  draws  p95ms maxgap  frozen concealed   down     up")
    for name, record in summary.items():
        fields = "cores mpvCores privateMiB 3D writesMiBs fps drawFps p95Ms maxGap frozenMs concealedMs downMs upMs"
        print(name, " ".join(f"{record[k]:6.2f}" if record.get(k) is not None else "     -" for k in fields.split()))
    (folder / "summary.json").write_text(json.dumps(summary, indent=2)+"\n")


if __name__ == "__main__":
    for arg in sys.argv[1:]:
        summarize(Path(arg))
