package com.workbuddy.control.model

enum class LowGuardState(val label: String) {
    LOW_GUARD("低额保护"),
    FORCE_ENABLED("强制启用"),
    MANUAL_DISABLED("手动停用"),
    ;

    fun next(): LowGuardState = when (this) {
        LOW_GUARD -> FORCE_ENABLED
        FORCE_ENABLED -> MANUAL_DISABLED
        MANUAL_DISABLED -> LOW_GUARD
    }
}

object LowGuardCycle {
    fun advance(state: LowGuardState): LowGuardState = state.next()

    fun snapshot(start: LowGuardState = LowGuardState.LOW_GUARD, steps: Int = 3): List<LowGuardState> {
        require(steps >= 0) { "steps must be non-negative" }
        return buildList {
            var current = start
            repeat(steps) {
                add(current)
                current = current.next()
            }
        }
    }
}

