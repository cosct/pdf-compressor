package com.cosct.pdfcompressor

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.Uri
import android.provider.DocumentsContract
import androidx.core.app.NotificationCompat
import androidx.core.net.toUri
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import androidx.documentfile.provider.DocumentFile
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.OneTimeWorkRequest
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.pdfcompressor.FfiException
import java.io.IOException
import java.util.UUID

/**
 * One queue item = one work request; the batch is a sequential unique-work
 * chain ([QUEUE_CHAIN]), so a killed process resumes at the interrupted item
 * through WorkManager's retry semantics. A per-item engine failure must NOT
 * return [Result.failure] — that would fail the whole chain — it is folded
 * into a success payload ([OUT_ERROR]) and the chain moves on. Passwords are
 * never persisted, so encrypted inputs fail here by design; the single-file
 * flow handles them interactively.
 */
class QueueWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {

    companion object {
        const val QUEUE_CHAIN = "pdf-compress-queue"
        const val TAG_ITEM = "pdf-queue-item"
        const val KEY_URI = "uri"
        const val KEY_TREE = "tree"
        const val KEY_PRESET = "preset"
        const val OUT_PERCENT = "percent"
        const val OUT_SAVED = "saved"
        const val OUT_OUTPUT_URI = "outputUri"
        const val OUT_NOT_SMALLER = "notSmaller"
        const val OUT_ERROR = "error"
        private const val CHANNEL_ID = "queue"
        private const val NOTIFICATION_ID = 42

        /** Enqueue a batch and record its display metadata. Suspends because
         *  WorkInfo exposes no input data — names/order live in
         *  [QueueMetaStore] (both sides survive process death). */
        suspend fun enqueueBatch(context: Context, uris: List<Uri>, tree: Uri, presetChoice: String) {
            val batch = System.currentTimeMillis()
            val requests: List<OneTimeWorkRequest> = uris.map { uri ->
                OneTimeWorkRequestBuilder<QueueWorker>()
                    .setInputData(
                        workDataOf(
                            KEY_URI to uri.toString(),
                            KEY_TREE to tree.toString(),
                            KEY_PRESET to presetChoice,
                        ),
                    )
                    .addTag(TAG_ITEM)
                    .build()
            }
            QueueMetaStore.add(
                context,
                uris.mapIndexed { index, uri ->
                    QueueItemMeta(
                        id = requests[index].id,
                        name = queryDisplayName(context, uri) ?: "document.pdf",
                        enqueuedAt = batch + index,
                        sourceUri = uri.toString(),
                    )
                },
            )
            enqueueSequential(WorkManager.getInstance(context), requests)
        }
    }

    override suspend fun doWork(): Result {
        val uri = inputData.getString(KEY_URI)?.toUri()
            ?: return Result.failure()
        val tree = inputData.getString(KEY_TREE)?.toUri()
            ?: return Result.failure()
        val displayName = queryDisplayName(applicationContext, uri) ?: "document.pdf"
        val presetChoice = inputData.getString(KEY_PRESET) ?: "auto"

        setForeground(foregroundInfo(displayName, 0))

        var terminal = false
        try {
            val bytes = readPdf(applicationContext, uri)

            // Auto resolves through the document's own analysis, same as the
            // single-file flow; an explicit preset skips the analysis pass.
            val preset = if (presetChoice == "auto") {
                PdfEngine.analyze(bytes).recommendedPreset
            } else {
                presetChoice
            }
            val progress = PdfEngine.Progress()
            val result = coroutineScope {
                val reporter = launch {
                    progress.latest.collect { update ->
                        if (update != null) {
                            val percent = update.percent.toInt()
                            setProgress(workDataOf(OUT_PERCENT to percent))
                            setForeground(foregroundInfo(displayName, percent))
                        }
                    }
                }
                try {
                    PdfEngine.compress(
                        bytes = bytes,
                        password = null,
                        settings = PdfEngine.presetSettings(preset),
                        progress = progress,
                    )
                } finally {
                    reporter.cancel()
                }
            }

            val output = Data.Builder().putInt(OUT_PERCENT, 100)
            if (!result.outputWasSmaller) {
                output.putBoolean(OUT_NOT_SMALLER, true)
            } else {
                val written = writeToTree(tree, displayName, result.bytes)
                output.putString(OUT_OUTPUT_URI, written.toString())
                output.putLong(OUT_SAVED, result.savedBytes.toLong())
            }
            terminal = true
            return Result.success(output.build())
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (cancelled: FfiException.Cancelled) {
            terminal = true
            return Result.success(
                workDataOf(OUT_PERCENT to 100, OUT_ERROR to "cancelled"),
            )
        } catch (failure: FfiException) {
            terminal = true
            val mapped = engineErrorMessage(failure, applicationContext)
            val message = applicationContext.getString(
                mapped.messageRes,
                *mapped.formatArgs.toTypedArray(),
            )
            return Result.success(
                workDataOf(OUT_PERCENT to 100, OUT_ERROR to message),
            )
        } catch (io: Exception) {
            terminal = true
            return Result.success(
                workDataOf(OUT_PERCENT to 100, OUT_ERROR to (io.message ?: "I/O error")),
            )
        } finally {
            // Release the queued item's source URI permission once this work
            // reaches a terminal outcome (unless still referenced by recents,
            // output tree, or another active queue item).
            if (terminal) {
                withContext(NonCancellable) {
                    runCatching {
                        QueueMetaStore.clearSourceUri(applicationContext, id)
                        releaseUnusedPersistableGrants(applicationContext)
                    }
                }
            }
        }
    }

    /** Each work ID owns at most one pending output URI in [QueueMetaStore].
     *  Retries clean up any previously interrupted/orphaned URI for this work ID
     *  before creating a new file, and cancellation/failure deletes the newly
     *  created document under [NonCancellable] so no orphan is left behind. */
    private suspend fun writeToTree(tree: Uri, displayName: String, bytes: ByteArray): Uri =
        withContext(Dispatchers.IO) {
            // Reclaim any orphan document left behind by an earlier killed attempt.
            QueueMetaStore.takePendingOutput(applicationContext, id)?.let { stale ->
                runCatching {
                    DocumentsContract.deleteDocument(applicationContext.contentResolver, stale.toUri())
                }
            }
            currentCoroutineContext().ensureActive()

            val dir = DocumentFile.fromTreeUri(applicationContext, tree)
                ?: throw IOException("output tree not accessible")
            val base = displayName
                .replace('\\', '/')
                .substringAfterLast('/')
                .replace(Regex("(?i)\\.pdf$"), "")
                .ifBlank { "document" } + "_optimized"
            val doc = dir.createFile("application/pdf", base)
                ?: throw IOException("cannot create output document")

            // Record ownership immediately after creation so process death or
            // cancellation can always reclaim this exact URI.
            withContext(NonCancellable) {
                QueueMetaStore.setPendingOutput(applicationContext, id, doc.uri.toString())
            }
            try {
                currentCoroutineContext().ensureActive()
                writeNewPdf(applicationContext, doc.uri, bytes)
                withContext(NonCancellable) {
                    QueueMetaStore.clearPendingOutput(applicationContext, id)
                }
                doc.uri
            } catch (failure: Throwable) {
                withContext(NonCancellable) {
                    runCatching {
                        DocumentsContract.deleteDocument(applicationContext.contentResolver, doc.uri)
                    }
                    runCatching {
                        QueueMetaStore.clearPendingOutput(applicationContext, id)
                    }
                }
                throw failure
            }
        }

    private fun foregroundInfo(displayName: String, percent: Int): ForegroundInfo {
        val manager = applicationContext.getSystemService(NotificationManager::class.java)
        if (manager.getNotificationChannel(CHANNEL_ID) == null) {
            manager.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_ID,
                    applicationContext.getString(R.string.queue_notification_channel),
                    NotificationManager.IMPORTANCE_LOW,
                ),
            )
        }
        val openApp = PendingIntent.getActivity(
            applicationContext,
            0,
            Intent(applicationContext, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val notification = NotificationCompat.Builder(applicationContext, CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle(applicationContext.getString(R.string.queue_notification_title))
            .setContentText("$displayName · $percent%")
            .setProgress(100, percent, false)
            .setOngoing(true)
            .setContentIntent(openApp)
            .build()
        return ForegroundInfo(
            NOTIFICATION_ID,
            notification,
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
        )
    }
}


/** Display metadata for one queued item. WorkInfo deliberately exposes no
 *  input data, so names and insertion order live here, persisted alongside
 *  WorkManager's own DB — both survive process death. */
data class QueueItemMeta(
    val id: UUID,
    val name: String,
    val enqueuedAt: Long,
    val sourceUri: String? = null,
)

private val Context.queueMetaDataStore by preferencesDataStore(name = "queue_meta")

object QueueMetaStore {

    private val KEY = stringPreferencesKey("items")
    private val KEY_PENDING_OUTPUTS = stringPreferencesKey("pending_outputs")

    private fun encode(list: List<QueueItemMeta>): String =
        list.joinToString("\n") { meta ->
            val safeName = meta.name.replace("|", "/").replace("\n", " ")
            val safeUri = (meta.sourceUri ?: "").replace("|", "").replace("\n", "")
            "${meta.id}|${meta.enqueuedAt}|$safeUri|$safeName"
        }

    private fun decode(raw: String): List<QueueItemMeta> =
        raw.lines().mapNotNull { line ->
            val parts = line.split("|", limit = 4)
            when (parts.size) {
                4 -> runCatching {
                    QueueItemMeta(
                        id = UUID.fromString(parts[0]),
                        name = parts[3],
                        enqueuedAt = parts[1].toLong(),
                        sourceUri = parts[2].ifEmpty { null },
                    )
                }.getOrNull()
                3 -> runCatching {
                    QueueItemMeta(UUID.fromString(parts[0]), parts[2], parts[1].toLong())
                }.getOrNull()
                else -> null
            }
        }

    private fun encodePending(map: Map<UUID, String>): String =
        map.entries.joinToString("\n") { (id, uri) -> "$id|${uri.replace("\n", "")}" }

    private fun decodePending(raw: String): MutableMap<UUID, String> {
        val map = LinkedHashMap<UUID, String>()
        for (line in raw.lines()) {
            val parts = line.split("|", limit = 2)
            if (parts.size == 2 && parts[1].isNotEmpty()) {
                runCatching { map[UUID.fromString(parts[0])] = parts[1] }
            }
        }
        return map
    }

    fun metas(context: Context): Flow<Map<UUID, QueueItemMeta>> =
        context.queueMetaDataStore.data.map { prefs ->
            decode(prefs[KEY] ?: "").associateBy { it.id }
        }

    suspend fun activeSourceUris(context: Context): Set<String> =
        decode(context.queueMetaDataStore.data.first()[KEY] ?: "")
            .mapNotNull { it.sourceUri }
            .toSet()

    suspend fun add(context: Context, items: List<QueueItemMeta>) {
        context.queueMetaDataStore.edit { prefs ->
            prefs[KEY] = encode(decode(prefs[KEY] ?: "") + items)
        }
    }

    suspend fun clearSourceUri(context: Context, id: UUID) {
        context.queueMetaDataStore.edit { prefs ->
            val updated = decode(prefs[KEY] ?: "").map { meta ->
                if (meta.id == id) meta.copy(sourceUri = null) else meta
            }
            prefs[KEY] = encode(updated)
        }
    }

    suspend fun setPendingOutput(context: Context, id: UUID, uri: String) {
        context.queueMetaDataStore.edit { prefs ->
            val map = decodePending(prefs[KEY_PENDING_OUTPUTS] ?: "")
            map[id] = uri
            prefs[KEY_PENDING_OUTPUTS] = encodePending(map)
        }
    }

    suspend fun clearPendingOutput(context: Context, id: UUID) {
        context.queueMetaDataStore.edit { prefs ->
            val map = decodePending(prefs[KEY_PENDING_OUTPUTS] ?: "")
            if (map.remove(id) != null) {
                prefs[KEY_PENDING_OUTPUTS] = encodePending(map)
            }
        }
    }

    suspend fun takePendingOutput(context: Context, id: UUID): String? {
        var existing: String? = null
        context.queueMetaDataStore.edit { prefs ->
            val map = decodePending(prefs[KEY_PENDING_OUTPUTS] ?: "")
            existing = map.remove(id)
            if (existing != null) {
                prefs[KEY_PENDING_OUTPUTS] = encodePending(map)
            }
        }
        return existing
    }

    /** Drop entries whose work is gone (pruned/cancelled queue), reclaim any
     *  orphaned pending output documents for removed work IDs, and release
     *  stale persistable URI permissions so the store never leaks grants. */
    suspend fun retain(context: Context, liveIds: Set<UUID>) {
        val orphans = mutableListOf<String>()
        context.queueMetaDataStore.edit { prefs ->
            prefs[KEY] = encode(decode(prefs[KEY] ?: "").filter { it.id in liveIds })
            val pending = decodePending(prefs[KEY_PENDING_OUTPUTS] ?: "")
            val staleIds = pending.keys.filter { it !in liveIds }
            for (staleId in staleIds) {
                pending.remove(staleId)?.let { orphans.add(it) }
            }
            if (staleIds.isNotEmpty()) {
                prefs[KEY_PENDING_OUTPUTS] = encodePending(pending)
            }
        }
        for (orphanUri in orphans) {
            runCatching {
                DocumentsContract.deleteDocument(context.contentResolver, orphanUri.toUri())
            }
        }
        runCatching { releaseUnusedPersistableGrants(context) }
    }
}


internal fun enqueueSequential(manager: WorkManager, requests: List<OneTimeWorkRequest>) {
    if (requests.isEmpty()) return
    var chain = manager.beginUniqueWork(QueueWorker.QUEUE_CHAIN, ExistingWorkPolicy.APPEND_OR_REPLACE, requests.first())
    requests.drop(1).forEach { chain = chain.then(it) }
    chain.enqueue()
}
