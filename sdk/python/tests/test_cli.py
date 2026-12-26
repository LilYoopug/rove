"""The rove-sdk command line against the mock API."""

import json
import threading
import time

import pytest
from mock_server import KEY

from rove.cli import main


@pytest.fixture
def cli(mock, monkeypatch, capsys):
    monkeypatch.setenv("ROVE_API_KEY", KEY)
    monkeypatch.setenv("ROVE_API_URL", mock.url)

    def call(*argv, stdin=None):
        if stdin is not None:
            import io

            monkeypatch.setattr("sys.stdin", io.StringIO(stdin))
        code = main(list(argv))
        out, err = capsys.readouterr()
        return code, out, err

    return call


def test_status_and_clients(cli, mock):
    code, out, err = cli("status")
    assert code == 0 and "session  active" in out and KEY not in out
    code, out, _ = cli("--json", "status")
    assert json.loads(out)["session"]["active"] is True
    assert cli("clients")[1].strip() == "no clients"
    code, out, _ = cli("launch", "--sandbox", "--wait")
    assert code == 0 and "sandbox" in out
    code, out, _ = cli("--json", "clients")
    assert [c["id"] for c in json.loads(out)] == [1]
    code, out, _ = cli("clients", "get", "1")
    assert out.startswith("   1  ready")
    assert cli("clients", "wait", "1")[0] == 0
    code, out, _ = cli("clients", "stop", "1")
    assert "stopping: 1" in out
    code, out, _ = cli("clients", "remove", "ended")
    assert "removed: 1" in out


def test_launch_options_reach_the_api(cli, mock):
    code, out, _ = cli("launch", "--place", "1818", "--account", "Main", "--account", "43", "--server-mode", "spread", "--no-physics", "--minutes", "5", "--stagger", "3")
    assert code == 0
    body = json.loads(mock.state.requests_to("POST", "/api/v1/clients")[-1]["body"])
    assert body == {"place_id": 1818, "accounts": ["Main", 43], "server_mode": "spread", "stagger_seconds": 3, "options": {"minutes": 5, "physics": False}}
    code, out, err = cli("launch", "--sandbox", "4")
    assert code == 1 and "422 rejected" in err
    code, out, err = cli("launch", "--sandbox", "9")
    assert code == 2 and "1 to 8" in err


def test_exec_from_file_stdin_and_code(cli, mock, tmp_path):
    cli("launch", "--sandbox")
    mock.state.on_execute = lambda s, c: {"values": [{"type": "number", "value": "42"}], "output": [{"seq": 1, "ts": 1, "level": "print", "text": s.strip()}]}
    script = tmp_path / "s.luau"
    script.write_text("return 6 * 7")
    code, out, _ = cli("exec", str(script))
    assert code == 0 and "=> number: 42" in out and "print  return 6 * 7" in out
    code, out, _ = cli("exec", "-", "--clients", "1", stdin="return 1")
    assert code == 0 and json.loads(mock.state.requests[-1]["body"])["clients"] == 1
    code, out, _ = cli("--json", "exec", "-e", "return 2", "--clients", "all")
    assert json.loads(out)["state"] == "done"
    mock.state.on_execute = lambda s, c: {"status": "error", "error": "script:1: boom"}
    code, out, _ = cli("exec", "-e", "boom")
    assert code == 1 and "error: script:1: boom" in out
    code, out, _ = cli("exec", "-e", "return 1", "--no-wait")
    assert "still running" in out
    job = json.loads(cli("--json", "exec", "-e", "return 1", "--no-wait")[1])["job"]
    assert cli("jobs", "get", job)[0] in (0, 1)


def test_logs_commands(cli, mock):
    for i in range(3):
        mock.state.add_line(1, f"line {i}")
    code, out, _ = cli("logs")
    assert out.count("line ") == 3 and "[1]" in out
    code, out, _ = cli("logs", "--client", "1", "--limit", "1")
    assert "line 2" in out and "line 1" not in out
    code, out, _ = cli("--json", "logs", "--search", "line 1")
    assert json.loads(out.splitlines()[0])["text"] == "line 1"
    code, out, _ = cli("logs", "--levels", "warn")
    assert out == ""


def test_events_command(cli, mock):

    def stop_soon():
        mock.state.wait_sockets(1)
        time.sleep(0.2)
        mock.state.drop_sockets()

    threading.Thread(target=stop_soon).start()
    code, out, _ = cli("events", "--no-reconnect", "--kinds", "client,job")
    lines = [json.loads(l) for l in out.splitlines()]
    assert code == 0 and [l["type"] for l in lines][:4] == ["connected", "hello", "session", "clients"] and lines[-1]["type"] == "disconnected"
    assert mock.state.requests[-1]["query"] == {"kinds": "client,job"}


def test_webhooks_and_accounts(cli, mock, monkeypatch):
    code, out, _ = cli("webhooks", "create", "https://example.com/h", "--events", "job")
    assert code == 0 and "secret (shown once): whsec_" in out
    monkeypatch.setenv("MY_SECRET", "s" * 20)
    code, out, _ = cli("--json", "webhooks", "create", "https://example.com/h2", "--secret-env", "MY_SECRET", "--clients", "1,2")
    hook = json.loads(out)
    assert "secret" not in hook and hook["clients"] == [1, 2]
    code, out, _ = cli("webhooks")
    assert out.count("wh_") == 2
    code, out, _ = cli("webhooks", "test", hook["id"])
    assert code == 0 and "delivered: True" in out
    assert cli("webhooks", "remove", hook["id"])[0] == 0
    code, out, err = cli("webhooks", "remove", hook["id"])
    assert code == 1 and "webhook_not_found" in err
    code, out, _ = cli("accounts")
    assert "builder_ana" in out and "(expired)" in out


def test_input_command(cli, mock):
    cli("launch", "--sandbox")
    mock.state.on_execute = lambda s, c: {"values": [{"type": "string", "value": json.dumps({"jumped": True, "states": ["Jumping"], "start_y": 1, "peak_y": 7, "rise": 6, "state": "Running"})}]}
    code, out, _ = cli("input", "1", "jump")
    assert code == 0 and json.loads(out)["jumped"] is True
    code, out, err = cli("input", "1", "walk-to", "1")
    assert code == 2 and "walk-to X Y Z" in err


def test_usage_and_errors(cli, mock, monkeypatch):
    assert cli()[0] == 2
    code, out, err = cli("clients", "get", "99")
    assert code == 1 and "client_not_found" in err
    monkeypatch.setenv("ROVE_API_KEY", "rove_000000000000_" + "C" * 43)
    code, out, err = cli("status")
    assert code == 1 and "401 unauthorized" in err and "rove_000000000000_" + "C" * 43 not in err
    monkeypatch.delenv("ROVE_API_KEY")
    monkeypatch.delenv("ROVE_KEY", raising=False)
    code, out, err = cli("status")
    assert code == 2 and "No API key" in err


def test_python_dash_m(mock, monkeypatch):
    import subprocess
    import sys

    env = dict(__import__("os").environ, ROVE_API_KEY=KEY, ROVE_API_URL=mock.url)
    out = subprocess.run([sys.executable, "-m", "rove", "--json", "status"], capture_output=True, text=True, env=env, timeout=30)
    assert out.returncode == 0 and json.loads(out.stdout)["key"]["id"] == "0123456789ab"
    out = subprocess.run([sys.executable, "-m", "rove", "--version"], capture_output=True, text=True, timeout=30)
    assert out.stdout.strip() == "rove-sdk 1.0.0"
