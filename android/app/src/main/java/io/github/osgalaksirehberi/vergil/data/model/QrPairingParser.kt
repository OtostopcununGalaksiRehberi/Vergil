package io.github.osgalaksirehberi.vergil.data.model

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonPrimitive
import java.net.URI

@Serializable
data class QrP2pPairingPayload(
    val v: Int,
    val app: String,
    val mode: String,
    @SerialName("node_id")
    val nodeId: String,
    @SerialName("relay_url")
    val relayUrl: String? = null,
    @SerialName("direct_addrs")
    val directAddrs: List<String> = emptyList(),
    @SerialName("pair_token")
    val pairToken: String,
)

sealed class QrParseResult {
    data class P2pSuccess(val payload: QrP2pPairingPayload) : QrParseResult()
    data class Error(val message: String) : QrParseResult()
}

object QrPairingParser {
    private const val V1_LEGACY_HTTP_VERSION = 1
    private const val V2_P2P_VERSION = 2
    private const val EXPECTED_APP = "vergil"
    private const val EXPECTED_P2P_MODE = "p2p"

    fun parse(raw: String): QrParseResult {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) {
            return QrParseResult.Error("QR içeriği boş.")
        }

        val root = try {
            VergilJson.instance.parseToJsonElement(trimmed) as? JsonObject
        } catch (_: Exception) {
            null
        } ?: return QrParseResult.Error("Geçersiz Vergil QR kodu.")

        val version = (root["v"] as? JsonPrimitive)?.intOrNull
            ?: return QrParseResult.Error("Geçersiz Vergil QR kodu.")

        val app = (root["app"] as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull
            ?: return QrParseResult.Error("Geçersiz Vergil QR kodu.")

        if (app != EXPECTED_APP) {
            return QrParseResult.Error("Bu QR kodu Vergil uygulamasına ait değil.")
        }

        return when (version) {
            V2_P2P_VERSION -> parseV2P2p(root)
            V1_LEGACY_HTTP_VERSION -> QrParseResult.Error(
                "Bu QR kodu eski HTTP sürümüne (v1) ait. Vergil Masaüstü uygulamasını v3'e güncelleyip yeni P2P QR kodu üretin.",
            )
            else -> QrParseResult.Error("Desteklenmeyen QR sürümü: v$version")
        }
    }

    private fun parseV2P2p(root: JsonObject): QrParseResult {
        val mode = root.stringField("mode")?.trim()
        if (mode != EXPECTED_P2P_MODE) {
            return QrParseResult.Error("Desteklenmeyen QR bağlantı modu.")
        }

        val nodeId = root.stringField("node_id")?.trim().orEmpty()
        if (nodeId.isEmpty()) {
            return QrParseResult.Error("P2P düğüm kimliği (node_id) eksik.")
        }

        val pairToken = root.stringField("pair_token")?.trim().orEmpty()
        if (pairToken.isEmpty()) {
            return QrParseResult.Error("Eşleme tokenı (pair_token) boş olamaz.")
        }

        val rawRelayUrl = root.stringField("relay_url")?.trim()?.takeIf { it.isNotEmpty() }
        val normalizedRelayUrl = if (rawRelayUrl != null) {
            normalizeRelayUrl(rawRelayUrl)
                ?: return QrParseResult.Error("Geçersiz röle URL adresi.")
        } else {
            null
        }

        val directAddrsElement = root["direct_addrs"]
        val directAddrs = when (directAddrsElement) {
            null -> emptyList()
            is JsonArray -> {
                val items = mutableListOf<String>()
                for (entry in directAddrsElement) {
                    val primitive = entry as? JsonPrimitive
                    if (primitive == null || !primitive.isString) {
                        return QrParseResult.Error("Geçersiz doğrudan adres listesi (direct_addrs).")
                    }
                    val cleaned = primitive.content.trim()
                    if (cleaned.isNotEmpty()) {
                        items.add(cleaned)
                    }
                }
                items
            }
            else -> return QrParseResult.Error("Geçersiz doğrudan adres listesi (direct_addrs).")
        }

        if (normalizedRelayUrl == null && directAddrs.isEmpty()) {
            return QrParseResult.Error("En az bir röle adresi veya doğrudan adres gerekli.")
        }

        return QrParseResult.P2pSuccess(
            QrP2pPairingPayload(
                v = V2_P2P_VERSION,
                app = EXPECTED_APP,
                mode = EXPECTED_P2P_MODE,
                nodeId = nodeId,
                relayUrl = normalizedRelayUrl,
                directAddrs = directAddrs,
                pairToken = pairToken,
            ),
        )
    }

    private fun JsonObject.stringField(key: String): String? {
        val element = this[key] ?: return null
        val primitive = runCatching { element.jsonPrimitive }.getOrNull() ?: return null
        if (!primitive.isString) return null
        return primitive.contentOrNull
    }

    private fun normalizeRelayUrl(rawUrl: String): String? {
        val trimmed = rawUrl.trim()
        if (trimmed.isEmpty()) return null
        val uri = try {
            URI(trimmed)
        } catch (_: Exception) {
            return null
        }
        val scheme = uri.scheme?.lowercase() ?: return null
        if (scheme != "https" && scheme != "http") return null
        val host = uri.host ?: return null
        if (host.isBlank()) return null
        return trimmed
    }
}
