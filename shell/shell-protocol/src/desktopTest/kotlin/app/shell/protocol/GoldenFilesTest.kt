package app.shell.protocol

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlinx.serialization.KSerializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** ARC-011: the Kotlin types read and write the same JSON as the Rust types. */
class GoldenFilesTest {
    private val dir = File(System.getProperty("golden.dir"))

    private val types: Map<String, KSerializer<*>> = mapOf(
        "HelloResult" to HelloResult.serializer(),
        "SessionInfo" to SessionInfo.serializer(),
        "SessionEventParams" to SessionEventParams.serializer(),
        "SessionSnapshot" to SessionSnapshot.serializer(),
        "A2uiActionParams" to A2uiActionParams.serializer(),
        "A2uiMessageParams" to A2uiMessageParams.serializer(),
        "FsListResult" to FsListResult.serializer(),
        "PairingOffer" to PairingOffer.serializer(),
        "DeviceListResult" to DeviceListResult.serializer(),
    )

    /** Every key of [expected] is present in [actual] with an equal value. */
    private fun assertCovers(expected: JsonElement, actual: JsonElement, at: String) {
        when (expected) {
            is JsonObject -> {
                assertTrue(actual is JsonObject, "$at: expected an object, got $actual")
                for ((k, v) in expected) {
                    val a = actual[k]
                    assertTrue(a != null, "$at.$k missing after round trip")
                    assertCovers(v, a, "$at.$k")
                }
            }
            is JsonArray -> {
                assertTrue(actual is JsonArray && actual.size == expected.size, "$at: array differs")
                expected.forEachIndexed { i, v -> assertCovers(v, actual[i], "$at[$i]") }
            }
            else -> assertEquals(expected, actual, at)
        }
    }

    @Test
    fun arc_011_every_golden_file_round_trips() {
        val files = dir.listFiles { f -> f.extension == "json" }.orEmpty()
        assertTrue(files.size >= types.size, "golden files found in $dir")
        for (file in files) {
            val type = file.name.substringBefore('.')
            @Suppress("UNCHECKED_CAST")
            val serializer = types[type] as? KSerializer<Any> ?: error("no Kotlin type registered for ${file.name}")
            val original = ProtocolJson.parseToJsonElement(file.readText())
            val decoded = ProtocolJson.decodeFromJsonElement(serializer, original)
            val reencoded = ProtocolJson.encodeToJsonElement(serializer, decoded)
            assertCovers(original, reencoded, file.name)
            assertEquals(decoded, ProtocolJson.decodeFromJsonElement(serializer, reencoded), file.name)
        }
    }

    @Test
    fun arc_012_unknown_fields_are_tolerated() {
        val newer = """{"coreVersion":"0.2.0","platform":"linux","protocolVersion":"0.2.0","localOnly":false,"a2uiCatalogs":[],"someFutureField":{"x":1}}"""
        val h = ProtocolJson.decodeFromString(HelloResult.serializer(), newer)
        assertEquals("0.2.0", h.protocolVersion)
    }
}
