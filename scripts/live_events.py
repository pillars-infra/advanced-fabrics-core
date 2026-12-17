"""Run the same exporter shipped in the Advanced Fabric Helm chart."""
from pathlib import Path
import runpy

_entry = Path(__file__).resolve().parents[1] / "charts/re8ch-advanced-fabric/files/live_events.py"
_exporter = runpy.run_path(str(_entry))
payloads = _exporter["payloads"]
if __name__ == "__main__":
    raise SystemExit(_exporter["main"]())
