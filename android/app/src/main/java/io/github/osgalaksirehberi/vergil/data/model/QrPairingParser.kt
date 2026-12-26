package io.github.osgalaksirehberi.vergil.data.model

import kotlinx.serialization.Serializable
import java.net.URI

@Serializable
data class QrPairingPayload(
    val v: Int,
    val app: String,
    val url: String,
    val token: String,
)

sealed class QrParseResult {
    data class Success(val payload: QrPairingPayload) : QrParseResult()
    data class Error(val message: String) : QrParseResult()
}

object QrPairingParser {
    private const val SUPPORTED_VERSION = 1
    private const val EXPECTED_APP = "vergil"

    fun parse(raw: String): QrParseResult {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) {
            return QrParseResult.Error("QR icerigi bos.")
        }

        val parsed = try {
            VergilJson.instance.decodeFromString<QrPairingPayload>(trimmed)
        } catch (_: Exception) {
            return QrParseResult.Error("Gecersiz Vergil QR kodu.")
        }

        if (parsed.v != SUPPORTED_VERSION) {
            return QrParseResult.Error("Desteklenmeyen QR surumu: v${parsed.v}")
        }

        if (parsed.app != EXPECTED_APP) {
            return QrParseResult.Error("Bu QR kodu Vergil uygulamasına ait degil.")
        }

        val normalizedUrl = normalizeAndValidateHttpsUrl(parsed.url)
            ?: return QrParseResult.Error("Sunucu URL'si gecerli bir HTTPS adresi olmalidir.")

        val token = parsed.token.trim()
        if (token.isEmpty()) {
            return QrParseResult.Error("Erisim tokeni bos olamaz.")
        }

        return QrParseResult.Success(
            parsed.copy(
                url = normalizedUrl,
                token = token,
            ),
        )
    }

    fun normalizeAndValidateHttpsUrl(rawUrl: String): String? {
        val trimmed = rawUrl.trim().trimEnd('/')
        if (trimmed.isEmpty()) return null
        val uri = try {
            URI(trimmed)
        } catch (_: Exception) {
            return null
        }
        val scheme = uri.scheme?.lowercase() ?: return null
        if (scheme != "https") return null
        val host = uri.host ?: return null
        if (host.isBlank()) return null
        return trimmed
    }
}
