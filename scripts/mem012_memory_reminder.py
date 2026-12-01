#!/usr/bin/env python3
# What：按会话统计用户提交，并在每十次时注入记忆检查提醒。
# Why：计数保持确定性，记忆筛选仍按 mem012 规则由模型执行。
import fcntl
import hashlib
import json
import os
import sys
from pathlib import Path


def main():
    event = json.load(sys.stdin)
    session_id = event.get("session_id")
    if not session_id:
        return
    codex_home = Path(os.environ.get("CODEX_HOME", Path.home() / ".codex"))
    state_dir = codex_home / "state" / "mem012-reminder"
    state_dir.mkdir(parents=True, exist_ok=True)
    key = hashlib.sha256(session_id.encode()).hexdigest()
    with (state_dir / f"{key}.count").open("a+") as state:
        fcntl.flock(state, fcntl.LOCK_EX)
        state.seek(0)
        try:
            count = int(state.read() or "0")
        except ValueError:
            count = 0
        count += 1
        state.seek(0)
        state.truncate()
        state.write(str(count))
        state.flush()
    if count % 10 == 0:
        prompt = (
            f"tip（本会话第 {count} 条用户消息）：检查最近 10 条用户消息及其上下文，筛选已确认、会影响未来行为且现有记忆未准确覆盖的信息。按 mem012-memory-skill 使用 mem012 记忆系统，先 search_memory，再 read_memory 核对；优先更新已有记忆，必要时创建。不要保存猜测、临时进度、仓库或文档可查信息、敏感内容；任何命令失败就停止并说明。回复中简短汇报结果；无候选时说明无新增，并提醒用户可补充希望长期记录的内容。若当前仍在执行任务，本次可延后，不要中断任务；任务完成后，在最终回复前再复核并按需记录。"
        )
        print(
            json.dumps(
                {
                    "systemMessage": f"tip：本会话第 {count} 条用户消息，已触发 mem012 记忆复核；若任务仍在进行，复核延后至任务完成。",
                    "hookSpecificOutput": {
                        "hookEventName": "UserPromptSubmit",
                        "additionalContext": prompt,
                    },
                },
                ensure_ascii=False,
            )
        )


if __name__ == "__main__":
    main()
