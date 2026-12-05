"""声の中継の並行（ThreadingHTTPServer）のテスト。声のエンジンは使わない。

合成（エンジンを叩く所）は 1 本ずつ。合成のあいだも ping・lookup・辞書は返る。

    python test_voice_concurrency.py
"""
import json
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import voice_server as vs  # noqa: E402
from test_voice_engine import PRESETS, Swap  # noqa: E402

SLOW = '''
import threading
import time
import wave
ENGINE_API = 1
NAME = "slowfake"
LABEL = "遅い偽のエンジン"
FEATURES = set()
PRESETS = "fake_presets.json"
RANGES = {"speed": (0.5, 2.0)}
LOCK = threading.Lock()
RUNNING = 0
MAX_RUNNING = 0
CALLS = 0
ENTERED = threading.Event()
RELEASE = threading.Event()

def check():
    pass

def voice_info(preset):
    return {}

def synthesize(speaker, text, out_path, presets, analyzed_text, entries, params):
    global RUNNING, MAX_RUNNING, CALLS
    with LOCK:
        RUNNING += 1
        CALLS += 1
        MAX_RUNNING = max(MAX_RUNNING, RUNNING)
    ENTERED.set()
    RELEASE.wait(10)
    time.sleep(0.05)
    with wave.open(str(out_path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(16000)
        w.writeframes(bytes(16000))
    with LOCK:
        RUNNING -= 1
    return {"duration": 0.5, "unread": [], "analyzed_text": "", "phonemes": None,
            "phoneme_durations": None, "durations_ignored": False}
'''


def post(port, path, body, timeout=20):
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=json.dumps(body).encode("utf-8"),
                                 headers={"Content-Type": "application/json"})
    return json.loads(urllib.request.urlopen(req, timeout=timeout).read())


def get(port, path, timeout=5):
    return json.loads(urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=timeout).read())


def test_ping_and_lookup_answer_during_synth_and_synth_is_one_at_a_time():
    with tempfile.TemporaryDirectory() as d, Swap():
        (Path(d) / "slow_tts.py").write_text(SLOW, encoding="utf-8")
        (Path(d) / "fake_presets.json").write_text(json.dumps(PRESETS), encoding="utf-8")
        mod = vs.load_engine(str(Path(d) / "slow_tts.py"))
        proj = Path(d) / "ep"
        (proj / "script").mkdir(parents=True)
        vs.set_project(proj)
        srv = vs.make_server(0)
        port = srv.server_address[1]
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            results = []

            def run(text):
                results.append(post(port, "/api/synth", {"speaker": "トーク1", "text": text}))

            ts = [threading.Thread(target=run, args=(t,)) for t in ("あ", "い", "う")]
            for t in ts:
                t.start()
            assert mod.ENTERED.wait(5), "合成が始まらない"
            # 合成の最中（エンジンの中で待たせている）でも、ping・lookup・辞書は返る
            t0 = time.time()
            assert get(port, "/api/ping")["ok"] is True
            assert post(port, "/api/lookup", {"items": [{"speaker": "トーク1", "text": "あ"}]})["results"] == [None]
            assert "entries" in get(port, "/api/dict")
            assert time.time() - t0 < 2.0, "合成を待たされた"
            mod.RELEASE.set()
            for t in ts:
                t.join(15)
            assert len(results) == 3 and all(r["duration"] == 0.5 for r in results)
            assert mod.MAX_RUNNING == 1, f"エンジンを同時に叩いた: {mod.MAX_RUNNING}"
            assert mod.CALLS == 3
        finally:
            srv.shutdown()
            srv.server_close()


def test_same_line_synthesized_by_two_threads_calls_engine_once():
    with tempfile.TemporaryDirectory() as d, Swap():
        (Path(d) / "slow_tts.py").write_text(SLOW, encoding="utf-8")
        (Path(d) / "fake_presets.json").write_text(json.dumps(PRESETS), encoding="utf-8")
        mod = vs.load_engine(str(Path(d) / "slow_tts.py"))
        mod.RELEASE.set()
        proj = Path(d) / "ep"
        (proj / "script").mkdir(parents=True)
        vs.set_project(proj)
        out = []
        ts = [threading.Thread(target=lambda: out.append(vs.synth({"speaker": "トーク1", "text": "同じ"}))) for _ in range(4)]
        for t in ts:
            t.start()
        for t in ts:
            t.join(15)
        assert len(out) == 4 and len({r["id"] for r in out}) == 1
        assert mod.CALLS == 1, f"同じ行を {mod.CALLS} 回作った"
        # 書きかけでないメタ（lookup が読む）
        assert json.loads((vs.CACHE / f"{out[0]['id']}.json").read_text(encoding="utf-8"))["duration"] == 0.5


def test_dict_writes_are_serialized():
    with tempfile.TemporaryDirectory() as d, Swap():
        import os
        os.environ["AK_VOICE_DICT"] = str(Path(d) / "voice_dict.json")
        try:
            proj = Path(d) / "ep"
            (proj / "script").mkdir(parents=True)
            vs.set_project(proj)
            srv = vs.make_server(0)
            port = srv.server_address[1]
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            try:
                def put(i):
                    post(port, "/api/dict", {"entries": [{"surface": f"語{i}", "reading": "ゴ"}]})
                ts = [threading.Thread(target=put, args=(i,)) for i in range(8)]
                for t in ts:
                    t.start()
                for t in ts:
                    t.join(15)
                es = get(port, "/api/dict")["entries"]
                assert len(es) == 1 and es[0]["surface"].startswith("語")  # 書きかけにならない
            finally:
                srv.shutdown()
                srv.server_close()
        finally:
            os.environ.pop("AK_VOICE_DICT", None)


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
            print("OK", name)
