package org.lighttouch.android

import org.junit.Assert.assertEquals
import org.junit.Test

class FilesSaveReadinessTest {
    @Test fun waitsForTheActivityBeforeResumingTheGuest() {
        assertEquals(FilesSaveReadiness.WAIT, filesSaveReadiness("paused", "", active = false, resumed = false))
        assertEquals(FilesSaveReadiness.WAIT, filesSaveReadiness("paused", "", active = true, resumed = false))
        assertEquals(FilesSaveReadiness.RESUME, filesSaveReadiness("paused", "", active = true, resumed = true))
    }

    @Test fun waitsForTheRunningGuestsUsbSocket() {
        assertEquals(FilesSaveReadiness.WAIT, filesSaveReadiness("running", "", active = true, resumed = true))
        assertEquals(FilesSaveReadiness.READY, filesSaveReadiness("running", "/tmp/mux.sock", active = true, resumed = true))
    }

    @Test fun waitsForFreshStateAfterThePicker() {
        assertEquals(FilesSaveReadiness.WAIT,
            filesSaveReadiness("running", "/tmp/stale.sock", active = true, resumed = true, fresh = false))
        assertEquals(FilesSaveReadiness.READY,
            filesSaveReadiness("running", "/tmp/fresh.sock", active = true, resumed = true, fresh = true))
    }

    @Test fun refusesAStoppedGuest() {
        for (status in listOf("stopping", "stopped", "failed")) {
            assertEquals(FilesSaveReadiness.UNAVAILABLE, filesSaveReadiness(status, "", active = true, resumed = true))
        }
    }
}
