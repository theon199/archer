"""Archer's wake word listener: openWakeWord on the default microphone.

Prints "ready" once listening and "wake <score>" for each detection on stdout;
errors go to stderr. Started and stopped by the Archer app.
"""
import argparse
import sys
import time

def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--model", required=True)
    p.add_argument("--threshold", type=float, default=0.5)
    a = p.parse_args()
    try:
        import numpy as np
        import sounddevice as sd
        from openwakeword.model import Model
        from openwakeword import utils
    except ImportError as e:
        print(f"missing Python package ({e.name}). Run: python3 -m pip install openwakeword sounddevice", file=sys.stderr)
        return 2
    try:
        # The shared feature models download once into the package folder.
        utils.download_models(model_names=["__none__"])
    except Exception:
        pass
    framework = "tflite" if a.model.endswith(".tflite") else "onnx"
    model = Model(wakeword_models=[a.model], inference_framework=framework)
    frame = 1280  # 80 ms at 16 kHz
    last = 0.0
    with sd.InputStream(samplerate=16000, channels=1, dtype="int16", blocksize=frame) as stream:
        print("ready", flush=True)
        while True:
            data, _ = stream.read(frame)
            scores = model.predict(np.squeeze(data))
            score = max(scores.values()) if scores else 0.0
            now = time.monotonic()
            if score >= a.threshold and now - last > 2.0:
                last = now
                print(f"wake {score:.2f}", flush=True)

if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(0)
    except Exception as e:
        print(f"wake word listener stopped: {e}", file=sys.stderr)
        sys.exit(1)
