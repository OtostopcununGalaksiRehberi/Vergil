package io.github.osgalaksirehberi.vergil.data.network

import io.github.osgalaksirehberi.vergil.data.model.ApiErrorResponse
import io.github.osgalaksirehberi.vergil.data.model.HealthResponse
import io.github.osgalaksirehberi.vergil.data.model.OverviewResponse
import io.github.osgalaksirehberi.vergil.data.model.ProjectDetailResponse
import io.github.osgalaksirehberi.vergil.data.model.QrPairingParser
import io.github.osgalaksirehberi.vergil.data.model.StartResponse
import io.github.osgalaksirehberi.vergil.data.model.StatsRange
import io.github.osgalaksirehberi.vergil.data.model.StatsResponse
import io.github.osgalaksirehberi.vergil.data.model.StopRequest
import io.github.osgalaksirehberi.vergil.data.model.StopResponse
import io.github.osgalaksirehberi.vergil.data.model.VergilJson
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.util.concurrent.TimeUnit

sealed class ApiResult<out T> {
    data class Success<T>(
        val data: T,
        val rawJson: String,
        val latencyMs: Long,
    ) : ApiResult<T>()

    data class Failure(
        val message: String,
        val httpCode: Int? = null,
        val isUnauthorized: Boolean = false,
        val isRateLimited: Boolean = false,
        val retryAfterSec: Int? = null,
        val isNetworkError: Boolean = false,
    ) : ApiResult<Nothing>()
}

class VergilApiClient(
    private val httpClient: OkHttpClient = defaultOkHttpClient(),
    private val json: Json = VergilJson.instance,
    private val enforceHttps: Boolean = true,
) {
    suspend fun getHealth(baseUrl: String, token: String): ApiResult<HealthResponse> =
        executeGet(baseUrl, token, listOf("api", "v1", "health")) { raw ->
            json.decodeFromString<HealthResponse>(raw)
        }

    suspend fun getOverview(baseUrl: String, token: String): ApiResult<OverviewResponse> =
        executeGet(baseUrl, token, listOf("api", "v1", "overview")) { raw ->
            json.decodeFromString<OverviewResponse>(raw)
        }

    suspend fun getProjectDetail(
        baseUrl: String,
        token: String,
        slug: String,
    ): ApiResult<ProjectDetailResponse> =
        executeGet(baseUrl, token, listOf("api", "v1", "projects", slug)) { raw ->
            json.decodeFromString<ProjectDetailResponse>(raw)
        }

    suspend fun getStats(
        baseUrl: String,
        token: String,
        range: StatsRange,
    ): ApiResult<StatsResponse> =
        executeGet(
            baseUrl = baseUrl,
            token = token,
            pathSegments = listOf("api", "v1", "stats"),
            queryParams = mapOf("range" to range.apiValue),
        ) { raw ->
            json.decodeFromString<StatsResponse>(raw)
        }

    suspend fun postProjectStop(
        baseUrl: String,
        token: String,
        slug: String,
        request: StopRequest,
    ): ApiResult<StopResponse> = withContext(Dispatchers.IO) {
        val url = buildUrl(baseUrl, listOf("api", "v1", "projects", slug, "stop"))
            ?: return@withContext ApiResult.Failure(
                message = "Geçersiz sunucu adresi. Yalnızca HTTPS desteklenir.",
            )
        val cleanToken = token.trim()
        if (cleanToken.isEmpty()) {
            return@withContext ApiResult.Failure(
                message = "Erişim tokenı tanımlı değil.",
                isUnauthorized = true,
            )
        }

        val payload = json.encodeToString(request)
        val req = Request.Builder()
            .url(url)
            .header("Authorization", "Bearer $cleanToken")
            .header("Accept", "application/json")
            .post(payload.toRequestBody(JSON_MEDIA_TYPE))
            .build()

        executeRequest(req) { raw ->
            json.decodeFromString<StopResponse>(raw)
        }
    }

    suspend fun postProjectStart(
        baseUrl: String,
        token: String,
        slug: String,
    ): ApiResult<StartResponse> = withContext(Dispatchers.IO) {
        val url = buildUrl(baseUrl, listOf("api", "v1", "projects", slug, "start"))
            ?: return@withContext ApiResult.Failure(
                message = "Geçersiz sunucu adresi. Yalnızca HTTPS desteklenir.",
            )
        val cleanToken = token.trim()
        if (cleanToken.isEmpty()) {
            return@withContext ApiResult.Failure(
                message = "Erişim tokenı tanımlı değil.",
                isUnauthorized = true,
            )
        }

        val req = Request.Builder()
            .url(url)
            .header("Authorization", "Bearer $cleanToken")
            .header("Accept", "application/json")
            .post(ByteArray(0).toRequestBody(null))
            .build()

        executeRequest(req) { raw ->
            json.decodeFromString<StartResponse>(raw)
        }
    }

    private suspend fun <T> executeGet(
        baseUrl: String,
        token: String,
        pathSegments: List<String>,
        queryParams: Map<String, String> = emptyMap(),
        parser: (String) -> T,
    ): ApiResult<T> = withContext(Dispatchers.IO) {
        val url = buildUrl(baseUrl, pathSegments, queryParams)
            ?: return@withContext ApiResult.Failure(
                message = "Geçersiz sunucu adresi. Yalnızca HTTPS desteklenir.",
            )
        val cleanToken = token.trim()
        if (cleanToken.isEmpty()) {
            return@withContext ApiResult.Failure(
                message = "Erişim tokenı tanımlı değil.",
                isUnauthorized = true,
            )
        }

        val req = Request.Builder()
            .url(url)
            .header("Authorization", "Bearer $cleanToken")
            .header("Accept", "application/json")
            .get()
            .build()

        executeRequest(req, parser)
    }

    private fun buildUrl(
        baseUrl: String,
        pathSegments: List<String>,
        queryParams: Map<String, String> = emptyMap(),
    ): okhttp3.HttpUrl? {
        val normalized = if (enforceHttps) {
            QrPairingParser.normalizeAndValidateHttpsUrl(baseUrl) ?: return null
        } else {
            baseUrl.trim().trimEnd('/').takeIf { it.isNotEmpty() } ?: return null
        }

        val parsed = normalized.toHttpUrlOrNull() ?: return null
        if (enforceHttps && !parsed.isHttps) return null

        val builder = parsed.newBuilder()
        pathSegments.forEach { segment ->
            builder.addPathSegment(segment)
        }
        queryParams.forEach { (k, v) ->
            builder.addQueryParameter(k, v)
        }
        return builder.build()
    }

    private fun <T> executeRequest(
        request: Request,
        parser: (String) -> T,
    ): ApiResult<T> {
        val startNs = System.nanoTime()
        return try {
            httpClient.newCall(request).execute().use { response ->
                val latencyMs = ((System.nanoTime() - startNs) / 1_000_000L).coerceAtLeast(1L)
                val bodyStr = response.body?.string().orEmpty()

                if (response.isSuccessful) {
                    return try {
                        ApiResult.Success(
                            data = parser(bodyStr),
                            rawJson = bodyStr,
                            latencyMs = latencyMs,
                        )
                    } catch (ex: Exception) {
                        ApiResult.Failure(
                            message = "Sunucu yanıtı çözümlenemedi: ${ex.message ?: "geçersiz JSON"}",
                            httpCode = response.code,
                        )
                    }
                }

                val parsedError = runCatching {
                    json.decodeFromString<ApiErrorResponse>(bodyStr)
                }.getOrNull()

                when (response.code) {
                    401 -> ApiResult.Failure(
                        message = "Yetkisiz erişim (401). Tokenı kontrol edin.",
                        httpCode = 401,
                        isUnauthorized = true,
                    )
                    429 -> {
                        val retrySec = parsedError?.retryAfterSec
                        val retryHint = if (retrySec != null) " (${retrySec}sn)" else ""
                        ApiResult.Failure(
                            message = "Çok fazla hatalı deneme (429)$retryHint.",
                            httpCode = 429,
                            isRateLimited = true,
                            retryAfterSec = retrySec,
                        )
                    }
                    else -> {
                        val detail = parsedError?.detail?.takeIf { it.isNotBlank() }
                            ?: parsedError?.error?.takeIf { it.isNotBlank() }
                            ?: "HTTP ${response.code}"
                        ApiResult.Failure(
                            message = detail,
                            httpCode = response.code,
                        )
                    }
                }
            }
        } catch (_: IOException) {
            ApiResult.Failure(
                message = "PC sunucusuna ulaşılamıyor.",
                isNetworkError = true,
            )
        } catch (ex: Exception) {
            ApiResult.Failure(
                message = ex.message ?: "Beklenmeyen bağlantı hatası.",
                isNetworkError = true,
            )
        }
    }

    companion object {
        private val JSON_MEDIA_TYPE = "application/json; charset=utf-8".toMediaType()

        fun defaultOkHttpClient(): OkHttpClient = OkHttpClient.Builder()
            .connectTimeout(8, TimeUnit.SECONDS)
            .readTimeout(15, TimeUnit.SECONDS)
            .writeTimeout(15, TimeUnit.SECONDS)
            .callTimeout(20, TimeUnit.SECONDS)
            .retryOnConnectionFailure(true)
            .build()
    }
}
