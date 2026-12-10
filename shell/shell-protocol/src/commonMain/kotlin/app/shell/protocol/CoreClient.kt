package app.shell.protocol

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.KSerializer
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.serializer

/** A line-oriented byte stream to the Core: socket, pipe or WebSocket. */
public interface LineTransport {
    /** Lines from the Core, without the trailing LF. Completes when the Core closes. */
    public val incoming: Flow<String>

    public suspend fun send(line: String)

    public suspend fun close()
}

/** Wire JSON settings: unknown fields from a newer minor version are tolerated (ARC-012). */
public val ProtocolJson: Json = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
    encodeDefaults = true
    classDiscriminatorMode = kotlinx.serialization.json.ClassDiscriminatorMode.POLYMORPHIC
}

public class RpcException(public val code: Long, message: String) : Exception(message) {
    public companion object {
        public const val INCOMPATIBLE_VERSION: Long = -32002
        public const val NOT_FOUND: Long = -32001
        public const val DENIED: Long = -32003
    }
}

/** A notification from the Core, decoded when the Shell knows its type. */
public sealed interface CoreNotification {
    public data class Event(public val params: SessionEventParams) : CoreNotification

    public data class A2ui(public val params: A2uiMessageParams) : CoreNotification

    /** From a newer Core: kept, not fatal (ARC-012). */
    public data class Unknown(public val method: String, public val params: JsonElement) : CoreNotification
}

/** Major versions must match (ARC-012). */
public fun isCompatible(ours: String, theirs: String): Boolean =
    ours.substringBefore('.') == theirs.substringBefore('.') && theirs.substringBefore('.').isNotEmpty()

/**
 * JSON-RPC 2.0 client for the Shell protocol (ARC-010). Requests are matched to
 * responses by id; notifications are published on [notifications].
 */
public class CoreClient(
    private val transport: LineTransport,
    scope: CoroutineScope,
    private val json: Json = ProtocolJson,
) {
    private val pending = mutableMapOf<Long, CompletableDeferred<JsonObject>>()
    private val lock = Mutex()
    private var nextId = 1L
    private val _notifications = MutableSharedFlow<CoreNotification>(extraBufferCapacity = 4096)
    public val notifications: SharedFlow<CoreNotification> = _notifications.asSharedFlow()

    private val reader: Job = scope.launch {
        try {
            transport.incoming.collect { line -> dispatch(line) }
        } finally {
            lock.withLock {
                pending.values.forEach { it.completeExceptionally(RpcException(-1, "connection closed")) }
                pending.clear()
            }
        }
    }

    private suspend fun dispatch(line: String) {
        if (line.isBlank()) return
        val msg = runCatching { json.parseToJsonElement(line).jsonObject }.getOrNull() ?: return
        val method = (msg["method"] as? JsonPrimitive)?.content
        if (method != null) {
            val params = msg["params"] ?: JsonNull
            val note = runCatching {
                when (method) {
                    Notifications.SESSION_EVENT ->
                        CoreNotification.Event(json.decodeFromJsonElement(SessionEventParams.serializer(), params))
                    Notifications.A2UI_MESSAGE ->
                        CoreNotification.A2ui(json.decodeFromJsonElement(A2uiMessageParams.serializer(), params))
                    else -> CoreNotification.Unknown(method, params)
                }
            }.getOrElse { CoreNotification.Unknown(method, params) }
            _notifications.emit(note)
            return
        }
        val id = (msg["id"] as? JsonPrimitive)?.longOrNull ?: return
        lock.withLock { pending.remove(id) }?.complete(msg)
    }

    /** Sends a request and decodes its result. */
    public suspend fun <P, R> call(
        method: String,
        params: P,
        paramsSerializer: KSerializer<P>,
        resultSerializer: KSerializer<R>,
    ): R {
        val deferred = CompletableDeferred<JsonObject>()
        val id = lock.withLock {
            val id = nextId++
            pending[id] = deferred
            id
        }
        val request = buildJsonObject {
            put("jsonrpc", JsonPrimitive("2.0"))
            put("id", JsonPrimitive(id))
            put("method", JsonPrimitive(method))
            put("params", json.encodeToJsonElement(paramsSerializer, params))
        }
        transport.send(request.toString())
        val reply = deferred.await()
        reply["error"]?.takeIf { it !is JsonNull }?.let { e ->
            val o = e.jsonObject
            throw RpcException(o["code"]?.jsonPrimitive?.longOrNull ?: -1, o["message"]?.jsonPrimitive?.content ?: "error")
        }
        return json.decodeFromJsonElement(resultSerializer, reply["result"] ?: JsonNull)
    }

    public suspend inline fun <reified P, reified R> call(method: String, params: P): R =
        call(method, params, serializer<P>(), serializer<R>())

    /** First call on every connection; refuses a Core of another major version (ARC-012). */
    public suspend fun hello(clientName: String): HelloResult {
        val result: HelloResult = call(Methods.CORE_HELLO, HelloParams(clientName = clientName, protocolVersion = PROTOCOL_VERSION))
        if (!isCompatible(PROTOCOL_VERSION, result.protocolVersion)) {
            transport.close()
            throw RpcException(
                RpcException.INCOMPATIBLE_VERSION,
                "Core speaks protocol ${result.protocolVersion}; this Shell needs $PROTOCOL_VERSION",
            )
        }
        return result
    }

    public suspend fun createSession(cwd: String, model: String? = null, mode: PermissionMode? = null): SessionInfo =
        call(Methods.SESSION_CREATE, SessionCreateParams(cwd = cwd, model = model, permissionMode = mode))

    public suspend fun listSessions(): List<SessionInfo> =
        call<Empty, SessionListResult>(Methods.SESSION_LIST, Empty()).sessions

    public suspend fun snapshot(sessionId: String): SessionSnapshot =
        call(Methods.SESSION_GET, SessionRef(sessionId = sessionId))

    public suspend fun prompt(sessionId: String, text: String): PromptDisposition =
        call<SessionTextParams, PromptResult>(Methods.SESSION_PROMPT, SessionTextParams(sessionId = sessionId, text = text)).disposition

    public suspend fun steer(sessionId: String, text: String) {
        call<SessionTextParams, Ack>(Methods.SESSION_STEER, SessionTextParams(sessionId = sessionId, text = text))
    }

    public suspend fun abort(sessionId: String) {
        call<SessionRef, Ack>(Methods.SESSION_ABORT, SessionRef(sessionId = sessionId))
    }

    public suspend fun setMode(sessionId: String, mode: PermissionMode) {
        call<SetPermissionModeParams, Ack>(Methods.SESSION_SET_PERMISSION_MODE, SetPermissionModeParams(mode = mode, sessionId = sessionId))
    }

    public suspend fun a2uiAction(params: A2uiActionParams): Boolean =
        call<A2uiActionParams, Ack>(Methods.A2UI_ACTION, params).ok

    public suspend fun listDir(path: String): List<FsEntry> =
        call<PathParams, FsListResult>(Methods.FS_LIST, PathParams(path = path)).entries

    public suspend fun readFile(path: String): FsReadResult = call(Methods.FS_READ, PathParams(path = path))

    public suspend fun models(): List<ModelInfo> = call<Empty, ModelListResult>(Methods.MODELS_LIST, Empty()).models

    public suspend fun close() {
        reader.cancel()
        transport.close()
    }
}
