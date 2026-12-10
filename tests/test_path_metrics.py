import ast
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / "charts/re8ch-advanced-fabric/files/node-measurement.py"


def load():
    tree = ast.parse(SOURCE.read_text(encoding="utf-8"))
    nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in {"prometheus_escape", "path_metric_lines"}]
    namespace = {}
    exec(compile(ast.Module(body=nodes, type_ignores=[]), str(SOURCE), "exec"), namespace)
    return namespace["path_metric_lines"]


def test_observed_paths_export_quantiles_and_loss():
    lines = load()('node="a"', {
        "t_rtt": {"state": "observed", "value": [{"scope": ["host", "b", "pod"], "p50Ms": 12.5, "p95Ms": 20}]},
        "l_path": {"state": "observed", "value": [{"scope": ["host", "b", "pod"], "lossRatio": 0.01}]},
    })
    assert 'advanced_fabric_path_rtt_ms{node="a",source_plane="host",target_node="b",target_plane="pod",quantile="0.5"} 12.5' in lines
    assert 'advanced_fabric_path_rtt_ms{node="a",source_plane="host",target_node="b",target_plane="pod",quantile="0.95"} 20' in lines
    assert 'advanced_fabric_path_loss_ratio{node="a",source_plane="host",target_node="b",target_plane="pod"} 0.01' in lines


def test_unavailable_or_malformed_paths_emit_no_samples():
    path_metric_lines = load()
    assert path_metric_lines('node="a"', {"t_rtt": {"state": "unavailable", "value": None}}) == []
    lines = path_metric_lines('node="a"', {"t_rtt": {"state": "observed", "value": [
        {"scope": ["host", None, "pod"], "p50Ms": 1}, {"scope": ["host", "b", "pod"], "p50Ms": None, "p95Ms": True}]}})
    assert not [line for line in lines if not line.startswith("#")]
