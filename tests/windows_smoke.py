"""Exercise discovery, shared collection and re-election with native Windows pipes."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

binary = Path("target/debug/rex-monitor.exe").resolve()
with tempfile.TemporaryDirectory(prefix="rex test ") as tmp:
    worker_log = Path(tmp, "workers")
    subprocess.run(["rustc", "--edition=2024", "tests/fixtures/windows_rex.rs",
                    "-o", Path(tmp, "rex.exe")], check=True)
    env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"],
               TEST_WORKERS=str(worker_log))

    def launch(count):
        return subprocess.Popen([binary, "--dump", "--count", str(count)], env=env,
                                stdout=subprocess.PIPE, text=True)

    def sample(proc):
        row = json.loads(proc.stdout.readline())
        assert row["host"] == "test-linux" and row["gpu"] == 70 and row["vram"] == 50, row

    owner = launch(10)
    sample(owner)
    peer = launch(22)
    sample(peer)
    assert owner.poll() is None and len(worker_log.read_text().splitlines()) == 1
    remaining, _ = peer.communicate(timeout=25)
    assert owner.wait(timeout=20) == peer.returncode == 0
    assert len(remaining.splitlines()) == 21
    assert len(worker_log.read_text().splitlines()) == 2, "expected one successor"
