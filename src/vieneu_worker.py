"""VieNeu-TTS batch worker, driven by ytdich (Rust).

Reads one JSON job on stdin:
    {"voice": "Minh Đức", "device": "mps", "batch": 48, "items": [{"text": "...", "out": "/abs/x.wav"}]}
Writes each item as a WAV file (skips files that already exist), loading the model once.
Progress goes to stdout as "DONE <n> <total>" lines; the last line is a JSON summary
{"failed": [{"out": ..., "error": ...}]}.
"""
import json
import os
import sys


def emit(line):
    print(line, flush=True)


def load_engine(device, batch):
    from vieneu import Vieneu

    if device == "cpu":
        return Vieneu()
    try:
        return Vieneu(device=device, max_batch_size=max(batch, 1))
    except Exception as exc:  # GPU unavailable: fall back to CPU (ONNX)
        print(f"VieNeu {device} lỗi ({exc}), chuyển sang CPU", file=sys.stderr)
        return Vieneu()


def save(engine, audio, out):
    tmp = out + ".part.wav"
    engine.save(audio, tmp)
    os.replace(tmp, out)


def main():
    job = json.load(sys.stdin)
    items = [it for it in job["items"] if not os.path.exists(it["out"])]
    total, done, failed = len(job["items"]), len(job["items"]) - len(items), []
    emit(f"DONE {done} {total}")
    if items:
        engine = load_engine(job.get("device", "mps"), int(job.get("batch", 48)))
        voice, step = job["voice"], max(int(job.get("batch", 48)), 1)
        for start in range(0, len(items), step):
            group = items[start:start + step]
            try:
                audios = engine.infer_batch([it["text"] for it in group], voice=voice)
                pairs = list(zip(group, audios))
            except Exception as exc:
                print(f"batch lỗi ({exc}), đọc từng câu", file=sys.stderr)
                pairs = []
                for it in group:
                    try:
                        pairs.append((it, engine.infer(it["text"], voice=voice)))
                    except Exception as one_exc:
                        failed.append({"out": it["out"], "error": f"{type(one_exc).__name__}: {one_exc}"})
            for it, audio in pairs:
                if audio is None or len(audio) == 0:
                    failed.append({"out": it["out"], "error": "âm thanh rỗng"})
                    continue
                save(engine, audio, it["out"])
                done += 1
            emit(f"DONE {done} {total}")
    emit(json.dumps({"failed": failed}, ensure_ascii=False))
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
