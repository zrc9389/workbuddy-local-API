package com.workbuddy.control.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.snapshots.SnapshotStateList

sealed interface DetailRoute {
    val key: String

    data object Settings : DetailRoute {
        override val key: String = "settings"
    }

    data object Pairing : DetailRoute {
        override val key: String = "pairing"
    }

    data object Tasks : DetailRoute {
        override val key: String = "tasks"
    }

    data object Usage : DetailRoute {
        override val key: String = "usage"
    }

    data class Step(val code: String) : DetailRoute {
        override val key: String = "step:$code"
    }

    data class Account(val uid: String) : DetailRoute {
        override val key: String = "account:$uid"
    }

    data class Log(val id: String) : DetailRoute {
        override val key: String = "log:$id"
    }

    companion object {
        fun fromKey(key: String): DetailRoute? = when {
            key == Settings.key -> Settings
            key == Pairing.key -> Pairing
            key == Tasks.key -> Tasks
            key == Usage.key -> Usage
            key.startsWith("step:") -> Step(key.substringAfter("step:"))
            key.startsWith("account:") -> Account(key.substringAfter("account:"))
            key.startsWith("log:") -> Log(key.substringAfter("log:"))
            else -> null
        }
    }
}

class DetailBackStack {
    val routes: SnapshotStateList<DetailRoute> = mutableStateListOf()

    var direction by mutableIntStateOf(1)
        private set

    val current: DetailRoute?
        get() = routes.lastOrNull()

    val isEmpty: Boolean
        get() = routes.isEmpty()

    fun pushDetail(route: DetailRoute) {
        if (routes.lastOrNull() == route) return
        direction = 1
        routes.add(route)
    }

    fun popDetail(): Boolean {
        if (routes.isEmpty()) return false
        direction = -1
        routes.removeAt(routes.lastIndex)
        return true
    }
}

val DetailBackStackSaver = listSaver<DetailBackStack, String>(
    save = { it.routes.map(DetailRoute::key) },
    restore = { keys ->
        DetailBackStack().apply {
            keys.mapNotNull(DetailRoute::fromKey).forEach(::pushDetail)
        }
    },
)
