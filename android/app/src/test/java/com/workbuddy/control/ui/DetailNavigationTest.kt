package com.workbuddy.control.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DetailNavigationTest {
    @Test
    fun stepPopReturnsToTasksAndThenMain() {
        val stack = DetailBackStack()
        stack.pushDetail(DetailRoute.Tasks)
        stack.pushDetail(DetailRoute.Step("02"))

        assertEquals(DetailRoute.Step("02"), stack.current)
        assertEquals(listOf(DetailRoute.Tasks, DetailRoute.Step("02")), stack.routes.toList())
        assertTrue(stack.popDetail())
        assertEquals(-1, stack.direction)
        assertEquals(DetailRoute.Tasks, stack.current)
        assertFalse(stack.isEmpty)

        assertTrue(stack.popDetail())
        assertNull(stack.current)
        assertTrue(stack.isEmpty)
        assertFalse(stack.popDetail())
    }

    @Test
    fun settingsPairingUsesTrueParentStack() {
        val stack = DetailBackStack()
        stack.pushDetail(DetailRoute.Settings)
        stack.pushDetail(DetailRoute.Pairing)

        assertEquals(DetailRoute.Pairing, stack.current)
        assertEquals(1, stack.direction)
        stack.popDetail()
        assertEquals(DetailRoute.Settings, stack.current)
        assertEquals(-1, stack.direction)
    }
}
