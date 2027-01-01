from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest
from test_e2e import HOST, children_of, held_image_export, partial_of, running

own_group = pytest.mark.skipif(sys.platform == "win32", reason="Windows has no process groups")

FRAMES = 2_400

EXPORT = """
import json, signal, sys
import alpha2

host, request, handled = sys.argv[1:]
interrupts = []
if handled == "handled":
    signal.signal(signal.SIGINT, lambda *_: interrupts.append(1))

told = []
def progress(report):
    if report.phase == "frames" and report.completed and not told:
        told.append(1)
        print("running", flush=True)

client = alpha2.HostClient(host_path=host, renderer="cpu")
arguments = json.load(open(request))
arguments["frame_rate"] = tuple(arguments["frame_rate"])
try:
    result = client.export(**arguments, on_progress=progress)
    print("finished", result["frames"], len(interrupts))
except KeyboardInterrupt:
    print("interrupted")
"""


def start_export(
    tmp_path: Path, output: Path, handled: str
) -> tuple[subprocess.Popen[str], list[int]]:
    request = tmp_path / "request.json"
    request.write_text(json.dumps(held_image_export(output, FRAMES), default=str))
    program = subprocess.Popen(
        [sys.executable, "-c", EXPORT, str(HOST), str(request), handled],
        stdout=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    assert program.stdout is not None
    assert program.stdout.readline() == "running\n"
    hosts = children_of(program.pid)
    assert len(hosts) == 1
    assert partial_of(output).exists()
    return program, hosts


@own_group
def test_ctrl_c_reaches_the_program_and_not_its_host(tmp_path: Path) -> None:
    output = tmp_path / "kept.mp4"
    program, _ = start_export(tmp_path, output, "handled")
    os.killpg(program.pid, signal.SIGINT)
    answer, _ = program.communicate(timeout=120)
    assert answer == f"finished {FRAMES} 1\n"
    assert output.exists() and not partial_of(output).exists()


@own_group
def test_ctrl_c_without_a_handler_ends_the_export_and_leaves_no_file(tmp_path: Path) -> None:
    output = tmp_path / "interrupted.mp4"
    program, [host] = start_export(tmp_path, output, "default")
    os.killpg(program.pid, signal.SIGINT)
    answer, _ = program.communicate(timeout=120)
    assert answer == "interrupted\n"
    until = time.monotonic() + 2
    while running(host) and time.monotonic() < until:
        time.sleep(0.02)
    assert not running(host)
    assert not output.exists() and not partial_of(output).exists()


DROP = """
import gc, json, os, sys, threading, time, warnings
import alpha2
sys.path.insert(0, sys.argv[2])
from test_e2e import children_of

def drop():
    for _ in range(20):
        alpha2.HostClient(host_path=sys.argv[1], renderer="cpu").capabilities()
    gc.collect()

with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    drop()
    until = time.monotonic() + 2
    while children_of(os.getpid()) and time.monotonic() < until:
        time.sleep(0.05)
    left = children_of(os.getpid())
    dropped = sum(issubclass(warning.category, ResourceWarning) for warning in caught)
    with alpha2.HostClient(host_path=sys.argv[1], renderer="cpu") as client:
        client.capabilities()
    del client
    gc.collect()
    closed = sum(issubclass(warning.category, ResourceWarning) for warning in caught) - dropped
    arguments = json.load(open(sys.argv[3]))
    arguments["frame_rate"] = tuple(arguments["frame_rate"])
    rendered = []
    worker = threading.Thread(
        target=lambda client: rendered.append(client.export(**arguments)["frames"]),
        args=(alpha2.HostClient(host_path=sys.argv[1], renderer="cpu"),),
    )
    worker.start()
    while worker.is_alive():
        gc.collect()
        worker.join(0.02)
print(len(left), dropped, closed, rendered)
"""


def test_a_dropped_client_ends_its_host_with_a_warning(tmp_path: Path) -> None:
    request = tmp_path / "request.json"
    request.write_text(json.dumps(held_image_export(tmp_path / "out.mp4", FRAMES), default=str))
    finished = subprocess.run(
        [sys.executable, "-c", DROP, str(HOST), str(Path(__file__).parent), str(request)],
        capture_output=True,
        text=True,
        timeout=300,
        env={**os.environ, "PYTHONPATH": str(Path(__file__).parents[1])},
    )
    assert finished.stdout == f"0 20 0 [{FRAMES}]\n", finished.stderr
