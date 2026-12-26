#!/usr/bin/env python3
"""Probe native graph behavior through a licensed Stata Bridge worker."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import xml.etree.ElementTree as ET


class Worker:
    def __init__(self, executable, directory, descriptors=()):
        directory.mkdir()
        self.directory = directory
        self.process = subprocess.Popen(
            [executable],
            cwd=directory,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            pass_fds=descriptors,
        )
        self.request_id = 0

    def __enter__(self):
        try:
            ready = self.receive()
            assert ready["message"]["event"] == "ready", ready
            return self
        except BaseException:
            self.__exit__()
            raise

    def __exit__(self, *_):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()

    def receive(self):
        deadline = threading.Timer(15, self.process.kill)
        deadline.start()
        try:
            return json.loads(self.process.stdout.readline())
        finally:
            deadline.cancel()

    def run(self, command, expected_code=0, show=True):
        self.request_id += 1
        request = {
            "version": 1,
            "id": self.request_id,
            "method": "execute",
            "params": {"task_id": self.request_id, "command": command},
        }
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()
        while True:
            message = self.receive()
            if message["kind"] == "response":
                break
        payload = message["message"]["data"]
        assert payload["return_code"] == expected_code, (command, payload)
        if show:
            print(f"{self.directory.name} > {command} [{expected_code}] {payload['output'].strip()}")
        return payload["output"]


def capture_exports(executable, root):
    commands = {
        "svg": 'graph export "{path}", as(svg) name(g1) replace',
        "pdf": 'graph export "{path}", as(pdf) name(g1) replace',
        "png": 'graph export "{path}", as(png) name(g1) replace',
        "jpg": 'graph export "{path}", as(jpg) name(g1) replace',
        "gph": 'graph save g1 "{path}", replace',
    }
    pipes = {format_: os.pipe() for format_ in commands}
    captured = {}

    def drain(format_, descriptor):
        with os.fdopen(descriptor, "rb") as pipe:
            captured[format_] = pipe.read()

    with Worker(executable, root / "pipe-exports", [write for _, write in pipes.values()]) as stata:
        threads = []
        for format_, (read, write) in pipes.items():
            os.close(write)
            thread = threading.Thread(target=drain, args=(format_, read), daemon=True)
            thread.start()
            threads.append(thread)

        stata.run("set graphics off")
        stata.run("sysuse auto, clear")
        stata.run('twoway (scatter price mpg) (lfit price mpg), name(g1) title("Original Objective")')
        for format_, command in commands.items():
            destination = f"/dev/fd/./{pipes[format_][1]}"
            expected_error = 198 if format_ in {"png", "jpg"} else 0
            stata.run(command.format(path=destination), expected_error)
        assert not list(stata.directory.iterdir())

        # Demonstrate console formatting with long graph names.
        for index in range(8):
            stata.run(f"graph copy g1 graph_long_name_for_probe_{index:05}", show=False)
        stata.run("set rmsg on")
        stata.run("quietly graph dir, memory", show=False)
        output = stata.run('display "LIST:" r(list)')
        assert "\n> " in output and "\nr; t=" in output

    for thread in threads:
        thread.join(timeout=5)
        assert not thread.is_alive()
    for format_, data in captured.items():
        print(f"pipe {format_}: {len(data)} bytes")
    assert ET.fromstring(captured["svg"]).tag.endswith("svg")
    assert captured["pdf"].startswith(b"%PDF-") and captured["pdf"].rstrip().endswith(b"%%EOF")
    assert captured["gph"].startswith(b"StataFileTM:00001:01000:LiveGPH:")
    assert not captured["png"] and not captured["jpg"]
    return captured["gph"]


def restore_and_edit(executable, root, gph):
    with Worker(executable, root / "restore") as stata:
        (stata.directory / "input.gph").write_bytes(gph)
        stata.run("set graphics off")
        stata.run("clear all")
        assert stata.run("display _N").strip() == "0"
        assert not stata.run("graph dir, memory").strip()
        stata.run("graph use input.gph, name(restored)")
        assert "74 observations on 2 variables" in stata.run("serset dir")
        assert "sized_textbox" in stata.run("classutil describe .restored.title", show=False)
        assert "Original Objective" in stata.run('display "`.restored.title.text[1]\'"')
        stata.run("graph export before.svg, name(restored)")
        stata.run("gr_edit .title.text = {}")
        stata.run("gr_edit .title.text.Arrpush Edited without dataset")
        stata.run("gr_edit .plotregion1.plot1.style.editstyle marker(fillcolor(red)) editcopy")
        stata.run("graph save restored edited.gph")
        for format_ in ("png", "jpg", "svg", "pdf"):
            stata.run(f"graph export revised.{format_}, name(restored)")
        before = (stata.directory / "before.svg").read_bytes()
        revised = (stata.directory / "revised.svg").read_bytes()
        assert b"Original Objective" in before
        assert b"Edited without dataset" in revised and b"Original Objective" not in revised
        assert b"fill:#FF0000" in revised
        assert ET.fromstring(revised).tag.endswith("svg")
        assert stata.run("display _N").strip() == "0"
        assert (stata.directory / "revised.png").read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
        assert (stata.directory / "revised.jpg").read_bytes().startswith(b"\xff\xd8")
        assert (stata.directory / "revised.pdf").read_bytes().startswith(b"%PDF-")

        stata.run("graph drop restored")
        stata.run("graph use edited.gph, name(restored)")
        assert "Edited without dataset" in stata.run('display "`.restored.title.text[1]\'"')


def test_pipe_restore(executable, root, gph):
    read, write = os.pipe()
    with Worker(executable, root / "pipe-restore", [read]) as stata:
        os.close(read)

        def feed():
            try:
                with os.fdopen(write, "wb") as pipe:
                    pipe.write(gph)
            except BrokenPipeError:
                pass

        thread = threading.Thread(target=feed, daemon=True)
        thread.start()
        path = f"/dev/fd/./{read}"
        stata.run(f'graph use "{path}", name(restored)', 601)
        assert not stata.run("graph dir, memory").strip()
        stata.run(f'file open bridge_probe using "{path}", read binary')
        stata.run("file read bridge_probe %1bu bridge_byte")
        assert stata.run("display bridge_byte").strip() == "83"
        stata.run("file seek bridge_probe 0", 198)
        stata.run("file close bridge_probe")
    thread.join(timeout=5)
    assert not thread.is_alive()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    args = parser.parse_args()
    if "STATA_APP_PATH" not in os.environ:
        parser.error("set STATA_APP_PATH to a licensed Stata app")
    # Keep probe files inside Cargo's ignored build directory.
    with tempfile.TemporaryDirectory(dir=args.worker.resolve().parent) as directory:
        root = Path(directory)
        gph = capture_exports(args.worker.resolve(), root)
        restore_and_edit(args.worker.resolve(), root, gph)
        test_pipe_restore(args.worker.resolve(), root, gph)


if __name__ == "__main__":
    main()
