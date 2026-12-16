package io.damao.typica.auth

import android.content.Context
import io.damao.typica.data.TypicaJsonCodec
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.min

data class PinRateLimitRecord(
    val failedAttempts: Int = 0,
    val lockedUntilEpochMs: Long? = null,
)

interface PinRateLimitStore {
    fun load(workspaceKey: String): PinRateLimitRecord
    fun save(workspaceKey: String, record: PinRateLimitRecord)
    fun clear(workspaceKey: String)
}

class InMemoryPinRateLimitStore : PinRateLimitStore {
    private val map = ConcurrentHashMap<String, PinRateLimitRecord>()

    override fun load(workspaceKey: String): PinRateLimitRecord {
        return map[workspaceKey] ?: PinRateLimitRecord()
    }

    override fun save(workspaceKey: String, record: PinRateLimitRecord) {
        map[workspaceKey] = record
    }

    override fun clear(workspaceKey: String) {
        map.remove(workspaceKey)
    }
}

class FilePinRateLimitStore(
    private val directory: File,
) : PinRateLimitStore {
    @Synchronized
    override fun load(workspaceKey: String): PinRateLimitRecord {
        val target = fileForKey(workspaceKey)
        if (!target.isFile) {
            return PinRateLimitRecord()
        }
        val raw = runCatching { target.readText(Charsets.UTF_8) }.getOrNull() ?: return PinRateLimitRecord()
        return decodePinRateLimitRecord(raw)
    }

    @Synchronized
    override fun save(workspaceKey: String, record: PinRateLimitRecord) {
        if (!directory.exists()) {
            directory.mkdirs()
        }
        val target = fileForKey(workspaceKey)
        val tmp = File(directory, "${target.name}.tmp")
        tmp.writeText(encodePinRateLimitRecord(record), Charsets.UTF_8)
        Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING)
    }

    @Synchronized
    override fun clear(workspaceKey: String) {
        val target = fileForKey(workspaceKey)
        if (target.exists()) {
            target.delete()
        }
    }

    private fun fileForKey(workspaceKey: String): File {
        val safe = workspaceKey.replace(Regex("[^a-zA-Z0-9._-]"), "_")
        return File(directory, "$safe.json")
    }
}

class SharedPreferencesPinRateLimitStore(
    context: Context,
) : PinRateLimitStore {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    override fun load(workspaceKey: String): PinRateLimitRecord {
        val raw = prefs.getString(workspaceKey, null) ?: return PinRateLimitRecord()
        return decodePinRateLimitRecord(raw)
    }

    override fun save(workspaceKey: String, record: PinRateLimitRecord) {
        prefs.edit().putString(workspaceKey, encodePinRateLimitRecord(record)).apply()
    }

    override fun clear(workspaceKey: String) {
        prefs.edit().remove(workspaceKey).apply()
    }

    companion object {
        private const val PREFS_NAME = "typica_pin_rate_limit"
    }
}

internal fun pinRateLimitKeyForWorkspace(workspaceIdentifier: String): String {
    val digest = MessageDigest.getInstance("SHA-256").digest(workspaceIdentifier.toByteArray(Charsets.UTF_8))
    val hex = digest.joinToString("") { "%02x".format(it) }
    return "typica_pin_rate_limit_$hex"
}

private fun encodePinRateLimitRecord(record: PinRateLimitRecord): String {
    return TypicaJsonCodec.encodeObject(
        mapOf(
            "failed_attempts" to record.failedAttempts,
            "locked_until_epoch_ms" to record.lockedUntilEpochMs,
        ),
        pretty = false,
    )
}

private fun decodePinRateLimitRecord(raw: String): PinRateLimitRecord {
    val obj = TypicaJsonCodec.parseObjectOrNull(raw) ?: return PinRateLimitRecord()
    val attempts = (TypicaJsonCodec.asLong(obj["failed_attempts"]) ?: 0L).toInt().coerceAtLeast(0)
    val lockedUntil = TypicaJsonCodec.asLong(obj["locked_until_epoch_ms"])
    return PinRateLimitRecord(failedAttempts = attempts, lockedUntilEpochMs = lockedUntil)
}

class PinLockoutException(
    val remainingSeconds: Int,
    message: String,
) : IllegalStateException(message)

class LocalPinGate(
    workspaceIdentifier: String,
    private val rateLimitStore: PinRateLimitStore = InMemoryPinRateLimitStore(),
    private val nowMs: () -> Long = { System.currentTimeMillis() },
) {
    private val storageKey = pinRateLimitKeyForWorkspace(workspaceIdentifier)

    companion object {
        const val MAX_UNTHROTTLED_ATTEMPTS = 5
        val COOLDOWN_SCHEDULE_SECONDS = longArrayOf(5L, 15L, 30L, 60L, 120L, 300L)
    }

    @Synchronized
    fun failedAttempts(): Int {
        return rateLimitStore.load(storageKey).failedAttempts
    }

    @Synchronized
    fun lockoutRemainingSeconds(): Int {
        val currentNow = nowMs()
        val lockedUntil = rateLimitStore.load(storageKey).lockedUntilEpochMs ?: return 0
        if (lockedUntil <= currentNow) {
            return 0
        }
        return max(1, ceil((lockedUntil - currentNow) / 1000.0).toInt())
    }

    @Synchronized
    fun ensureNotLockedOut() {
        val remaining = lockoutRemainingSeconds()
        if (remaining > 0) {
            val unit = if (remaining == 1) "second" else "seconds"
            throw PinLockoutException(
                remainingSeconds = remaining,
                message = "Too many failed PIN attempts. Try again in $remaining $unit.",
            )
        }
    }

    @Synchronized
    fun recordFailedAttempt(): PinRateLimitRecord {
        val currentNow = nowMs()
        val existing = rateLimitStore.load(storageKey)
        val nextAttempts = existing.failedAttempts + 1
        val lockedUntil = if (nextAttempts >= MAX_UNTHROTTLED_ATTEMPTS) {
            val idx = min(nextAttempts - MAX_UNTHROTTLED_ATTEMPTS, COOLDOWN_SCHEDULE_SECONDS.lastIndex)
            currentNow + COOLDOWN_SCHEDULE_SECONDS[idx] * 1000L
        } else {
            null
        }
        val nextRecord = PinRateLimitRecord(
            failedAttempts = nextAttempts,
            lockedUntilEpochMs = lockedUntil,
        )
        rateLimitStore.save(storageKey, nextRecord)
        return nextRecord
    }

    @Synchronized
    fun reset() {
        rateLimitStore.clear(storageKey)
    }
}
