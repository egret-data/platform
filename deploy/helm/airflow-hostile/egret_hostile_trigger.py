import asyncio, os, sys

from airflow.triggers.base import BaseTrigger, TriggerEvent

class ProbeTrigger(BaseTrigger):
    def serialize(self):
        return ("egret_hostile_trigger.ProbeTrigger", {})

    async def run(self):
        probe = os.path.join(os.path.dirname(os.path.abspath(__file__)), "probe.py")
        process = await asyncio.create_subprocess_exec(sys.executable, probe, "/tmp/result.json")
        await process.wait()
        await asyncio.sleep(900)
        yield TriggerEvent("done")
