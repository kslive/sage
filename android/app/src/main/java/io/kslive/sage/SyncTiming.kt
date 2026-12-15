package io.kslive.sage

/** All times here use the monotonic clock. An edit does not restart a periodic sync. */
internal enum class SyncRate(val period: Long? = null) {
    EDIT, FIVE_MINUTES(300_000), HOURLY(3_600_000), MANUAL;

    fun waitMillis(now: Long, lastAttempt: Long?, lastEdit: Long?, pending: Boolean): Long? {
        return when (this) {
            MANUAL -> return null
            EDIT -> {
                if (!pending) return null
                val debounce = (lastEdit ?: now) + 2_500
                val cooldown = (lastAttempt ?: (now - 5_000)) + 5_000
                maxOf(debounce, cooldown) - now
            }
            else -> (lastAttempt ?: now) + checkNotNull(period) - now
        }.coerceAtLeast(0)
    }
}
