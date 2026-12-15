package io.kslive.sage

import org.junit.Assert.*
import org.junit.Test

class SyncTimingTest {
    @Test fun neverScheduleManualOrEmptyEdits() {
        for (now in listOf(0L,30_000L,4_000_000L)) {
            assertNull(SyncRate.MANUAL.waitMillis(now,0,now,true))
            assertNull(SyncRate.EDIT.waitMillis(now,0,now,false))
        }
    }

    @Test fun onChangeWaitsForTypingAndRateLimit() {
        assertEquals(2_500L,SyncRate.EDIT.waitMillis(100,null,100,true))
        assertEquals(4_000L,SyncRate.EDIT.waitMillis(3_000,2_000,3_000,true))
        assertEquals(1_000L,SyncRate.EDIT.waitMillis(6_000,2_000,3_100,true))
        assertEquals(0L,SyncRate.EDIT.waitMillis(8_000,2_000,3_100,true))
    }

    @Test fun newEditDoesNotPostponeFiveMinuteOrHourlySync() {
        assertEquals(300_000L,SyncRate.FIVE_MINUTES.waitMillis(4_000,null,null,false))
        assertEquals(1_000L,SyncRate.FIVE_MINUTES.waitMillis(310_000,11_000,310_000,true))
        assertEquals(3_600_000L,SyncRate.HOURLY.waitMillis(50_000,50_000,null,false))
        assertEquals(1_000L,SyncRate.HOURLY.waitMillis(3_600_000,1_000,3_600_000,true))
        assertEquals(0L,SyncRate.HOURLY.waitMillis(4_500_000,1_000,null,false))
    }
}
