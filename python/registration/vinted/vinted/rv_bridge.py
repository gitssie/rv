"""Line-delimited private pipe adapter for RV; the StateChart owns all routing.

No network access until an explicit start/resume command. No credentials or raw
exceptions are emitted. Checkpoints and IP claims are synchronously acknowledged
by the RV host before the engine can dispatch its next mutation.
"""
import json
import queue
import sys
import threading
import time
from contextlib import contextmanager


def graph():
    from statemachine.contrib.diagram import extract
    from .registration import RegistrationFlow
    ir = extract(RegistrationFlow)
    return {
        "capabilities": {"current_network": True, "manual_starts": ["prepare_ipbaseline"]},
        "nodes": [{"id": s.id, "value": s.value, "name": str(s.name),
                   "parent": s.parent.id if s.parent else None,
                   "initial": s.initial, "final": s.final}
                  for s in RegistrationFlow.states_map.values()],
        "edges": [{"id": f"edge-{i}", "source": t.source,
                   "targets": t.targets, "event": t.event,
                   "guards": t.guards, "internal": t.is_internal}
                  for i, t in enumerate(ir.transitions)],
    }


class Pipe:
    def __init__(self):
        self.lock = threading.RLock()
        self.responses = queue.Queue()
        self.stop = threading.Event()

    def emit(self, value):
        with self.lock:
            print(json.dumps(value, ensure_ascii=False), flush=True)

    def listen(self):
        try:
            for line in sys.stdin:
                value = json.loads(line)
                if value.get("command") == "stop":
                    self.stop.set()
                else:
                    self.responses.put(value)
        finally:
            self.stop.set()
            self.responses.put({"error": "host_disconnected"})

    def rpc(self, method, **values):
        # Serialize statechart callback and invoke threads on one private channel.
        with self.lock:
            self.emit({"type": "rpc", "method": method, **values})
            try:
                reply = self.responses.get(timeout=30)
            except queue.Empty:
                from .checkpoint import CheckpointError
                raise CheckpointError("host_storage_timeout") from None
            if reply.get("error"):
                from .checkpoint import CheckpointError
                raise CheckpointError("host_storage_failed")
            return reply.get("value")


class HostCheckpoint:
    def __init__(self, pipe, run_id):
        self.pipe = pipe
        self.run_id=run_id
        self.path = f"sqlite:{run_id}"

    @contextmanager
    def locked(self):
        # Host holds the OS device lock for the full child lifetime, including
        # checkpoint reads/writes and cleanup; it also validates the run binding.
        yield

    def load(self):
        return self.pipe.rpc("checkpoint_load",run_id=self.run_id)

    def save(self, value):
        self.pipe.rpc("checkpoint_save", run_id=self.run_id,value=value)

    def finish(self):
        # Do not erase the final checkpoint until the host has durably recorded
        # the terminal result. A pipe failure must leave recoverable evidence.
        pass


class HostHistory:
    def __init__(self, pipe,run_id):
        self.pipe = pipe
        self.run_id=run_id

    def claim(self, ip):
        return self.pipe.rpc("ip_claim", run_id=self.run_id,ip=ip)


def safe_progress(value):
    result = {k: value[k] for k in ("status", "phase", "resume_state", "timestamp",
              "submit_retries", "automatic_recoveries", "query_retries") if k in value}
    failure = value.get("error")
    if isinstance(failure, dict):
        result["error"] = {k: failure[k] for k in
                           ("code", "phase", "exception_type", "outcome_unknown",
                            "retryable_read", "http_status", "ocr_recoveries") if k in failure}
        if failure.get("observed_page") in ("unknown","form","verification","welcome","email_choice",
                "cookies","onboarding","home","profile","save_password","phone_required",
                "validation_error","email_taken","account_blocked","ip_blocked"):
            result["error"]["observed_page"]=failure["observed_page"]
        count=failure.get("ocr_observations")
        if type(count) is int and count>=0:result["error"]["ocr_observations"]=count
    result.setdefault("timestamp", time.time())
    return result


def execute(command, pipe):
    from zxtouch.client import zxtouch
    from .registration import RegistrationInputs, run_registration, resume_registration
    from .lifecycle import registration_process
    items=command.get("items") or [{"run_id":command["run_id"],"resume":command["command"]=="resume","inputs":command.get("inputs")}]
    pipe.current_run=items[0]["run_id"]
    if pipe.stop.is_set():raise InterruptedError
    device=zxtouch(command["host"],port=command["port"],password=command["password"],timeout=15)
    result=None
    after_discard=None
    email_taken=False
    with registration_process(device):
        for item in items:
            if pipe.stop.is_set():
                if result is None:raise InterruptedError
                break
            pipe.current_run=item["run_id"]
            checkpoint=HostCheckpoint(pipe,pipe.current_run)
            history=HostHistory(pipe,pipe.current_run)
            options=dict(checkpoint_store=checkpoint,history=history,stop_event=pipe.stop,
                on_progress=lambda value,run_id=pipe.current_run:pipe.rpc("progress",run_id=run_id,value=safe_progress(value)))
            if item.get("resume"):
                result=resume_registration(device,checkpoint.path,**options)
            else:
                inputs=item["inputs"]
                if email_taken:inputs={**inputs,"prepared_environment":True}
                result=run_registration(device,RegistrationInputs(**inputs),after_discard=after_discard,start_at=item.get("start_at"),**options)
            # Commit this account before admitting the next account. This is an
            # ordered account loop, not a second state-machine implementation.
            pipe.rpc("account_result",run_id=pipe.current_run,value=safe_progress(result))
            email_taken=(result.get("resume_state")=="register_email_back"
                and (result.get("error") or {}).get("code")=="email_taken")
            if result["status"] not in ("completed","discarded") and not email_taken:break
            after_discard=result.get("discard_receipt") if result["status"]=="discarded" else None
    return safe_progress(result)


def main():
    if sys.argv[1:] == ["--graph"]:
        print(json.dumps(graph(), ensure_ascii=False))
        return
    command = json.loads(sys.stdin.readline())
    if command.get("command") not in ("start", "resume", "batch"):
        raise ValueError("unsupported_command")
    pipe = Pipe()
    pipe.current_run=(command.get("items") or [{"run_id":command["run_id"]}])[0]["run_id"]
    threading.Thread(target=pipe.listen, daemon=True).start()
    try:
        result = execute(command, pipe)
    except BaseException as error:
        # Never expose exception text: HTTP errors can contain credential URLs.
        result = {"status": "blocked", "phase": "bridge",
                  "timestamp": time.time(), "error": {
                      "code": "bridge_interrupted" if isinstance(error, (KeyboardInterrupt, InterruptedError)) else "bridge_failed",
                      "exception_type": type(error).__name__, "outcome_unknown": True}}
    pipe.emit({"type": "result", "run_id":pipe.current_run,"value": result})


if __name__ == "__main__":
    main()
