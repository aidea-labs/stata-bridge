#!/usr/bin/env python3
"""Probe editable GPH over pipes and descriptor I/O on anonymous shared memory."""

import argparse
from multiprocessing.shared_memory import SharedMemory
import os
from pathlib import Path
import tempfile
import threading
import xml.etree.ElementTree as ET

from native_graph_probe import Worker


def capture_and_edit(executable, root):
    operations = ["gph_before", "svg_before", "gph_after", "svg_after", "pdf", "png", "jpg"]
    pipes = {name: os.pipe() for name in operations}
    captured = {}

    def drain(name, fd):
        with os.fdopen(fd, "rb") as stream:
            captured[name] = stream.read()

    with Worker(executable, root / "memory-export", [w for _, w in pipes.values()]) as stata:
        readers = []
        for name, (read, write) in pipes.items():
            os.close(write)
            reader = threading.Thread(target=drain, args=(name, read), daemon=True)
            reader.start()
            readers.append(reader)

        def export(name, format_, code=0):
            path = f"/dev/fd/./{pipes[name][1]}"
            command = (
                f'graph save g1 "{path}", replace' if format_ == "gph"
                else f'graph export "{path}", as({format_}) name(g1) replace'
            )
            stata.run(command, code)

        stata.run("set graphics off")
        stata.run("sysuse auto, clear")
        stata.run('scatter price mpg, title("Memory probe before") name(g1)')
        assert stata.run('display "`.g1.title.text[1]\'"').strip() == "Memory probe before"
        key = stata.run('display "`.g1.objkey\'"').strip()
        assert key.startswith("__key(")
        assert "sized_textbox" in stata.run("classutil describe .g1.title", show=False)
        export("gph_before", "gph")
        export("svg_before", "svg")

        stata.run("gr_edit .title.text = {}")
        stata.run("gr_edit .title.text.Arrpush Memory probe after")
        assert stata.run('display "`.g1.title.text[1]\'"').strip() == "Memory probe after"
        assert stata.run('display "`.g1.objkey\'"').strip() == key
        export("gph_after", "gph")
        export("svg_after", "svg")
        export("pdf", "pdf")
        export("png", "png", 198)
        export("jpg", "jpg", 198)
        assert not list(stata.directory.iterdir())

    for reader in readers:
        reader.join(timeout=5)
        assert not reader.is_alive()
    for name in operations:
        print(f"{name}: {len(captured[name])} bytes")
    for version in ("before", "after"):
        title = f"Memory probe {version}".encode()
        assert ET.fromstring(captured[f"svg_{version}"]).tag.endswith("svg")
        assert title in captured[f"svg_{version}"]
        assert captured[f"gph_{version}"].startswith(b"StataFileTM:00001:01000:LiveGPH:")
    assert b".title.text.Arrpush Memory probe after" in captured["gph_after"]
    assert captured["gph_before"] != captured["gph_after"]
    assert captured["pdf"].startswith(b"%PDF-") and captured["pdf"].rstrip().endswith(b"%%EOF")
    assert not captured["png"] and not captured["jpg"]
    return captured["gph_after"]


def shared_memory_restore(executable, root, gph):
    memory = SharedMemory(create=True, size=len(gph))
    try:
        memory.unlink()  # The mapped region and its fd survive without a name.
        memory.buf[:len(gph)] = gph
        fd = memory._fd  # CPython experiment only. SharedMemory has no public fileno().
        for label, operation in [
            ("read", lambda: os.read(fd, 1)),
            ("write", lambda: os.write(fd, gph[:1])),
            ("seek", lambda: os.lseek(fd, 0, os.SEEK_SET)),
        ]:
            try:
                result = operation()
            except OSError as error:
                print(f"shm descriptor {label}: errno {error.errno} ({error.strerror})")
            else:
                raise AssertionError(f"shm descriptor {label} unexpectedly succeeded: {result}")

        with Worker(executable, root / "shm-restore", [fd]) as stata:
            path = f"/dev/fd/./{fd}"
            stata.run("clear all")
            stata.run(f'graph use "{path}", name(restored)', 601)
            # Ask the low-level format reader to open the fd without suffix inference.
            stata.run(f'gs_filetype "{path}"', 601)
            assert not stata.run("graph dir, memory").strip()
            assert stata.run("display _N").strip() == "0"
            assert not list(stata.directory.iterdir())
        assert memory.buf[:len(gph)] == gph
    finally:
        memory.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    args = parser.parse_args()
    if "STATA_APP_PATH" not in os.environ:
        parser.error("set STATA_APP_PATH to a licensed Stata app")
    executable = args.worker.resolve()
    with tempfile.TemporaryDirectory(dir=executable.parent) as directory:
        root = Path(directory)
        gph = capture_and_edit(executable, root)
        shared_memory_restore(executable, root, gph)


if __name__ == "__main__":
    main()
