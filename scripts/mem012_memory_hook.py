#!/usr/bin/env python3
# What：按会话统计用户提交，并在每十次时注入记忆检查提醒。
# Why：计数保持确定性，记忆筛选仍按 mem012 规则由模型执行。
import fcntl
import hashlib
import json
import os
import sys
from pathlib import Path


def handle_stop(event, state_dir, key):
    # What：消费同一轮次的待复核标记，并请求 Codex 自动继续执行。
    # Why：先消费再继续，配合 stop_hook_active 避免复核结束后反复触发。
    if event.get("stop_hook_active"):
        return
    pending_path = state_dir / f"{key}.pending"
    with (state_dir / f"{key}.count").open("a+") as state:
        fcntl.flock(state, fcntl.LOCK_EX)
        try:
            pending = json.loads(pending_path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return
        if pending.get("turn_id") != event.get("turn_id"):
            return
        pending_path.unlink()
    reason = (
        f"请完成本会话第 {pending['count']} 条用户消息触发的 mem012 记忆复核："
        "检查最近 10 条用户消息及其上下文，筛选已确认、会影响未来行为且现有记忆未准确覆盖的信息。"
        "按 mem012-memory-skill 先 search_memory，再 read_memory 核对；优先更新已有记忆，必要时创建。"
        "不要保存猜测、临时进度、仓库或文档可查信息、敏感内容。"
        "任何命令失败就停止本次记忆操作并说明；完成后简短汇报结果，无候选时说明无新增。"
    )
    print(json.dumps({"decision": "block", "reason": reason}, ensure_ascii=False))


def main():
    event = json.load(sys.stdin)
    event_name = event.get("hook_event_name", "UserPromptSubmit")
    if event_name not in ("UserPromptSubmit", "Stop"):
        return
    session_id = event.get("session_id")
    if not session_id:
        return
    codex_home = Path(os.environ.get("CODEX_HOME", Path.home() / ".codex"))
    state_dir = codex_home / "state" / "mem012-reminder"
    state_dir.mkdir(parents=True, exist_ok=True)
    key = hashlib.sha256(session_id.encode()).hexdigest()
    # What：按事件分流，保留用户提交时的 tip 提示。
    # Why：Stop 的接续检查不能作为用户消息再次计数。
    if event_name == "Stop":
        handle_stop(event, state_dir, key)
        return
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
            # What：保存本次待复核的消息计数与轮次。
            # Why：让 Stop 在任务结束时接续复核，并与计数共用锁避免状态竞争。
            pending = {
                "count": count,
                "turn_id": event.get("turn_id"),
            }
            (state_dir / f"{key}.pending").write_text(
                json.dumps(pending), encoding="utf-8"
            )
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
