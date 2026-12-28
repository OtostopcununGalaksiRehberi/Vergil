package io.github.osgalaksirehberi.vergil.data.model

sealed class ApiResult<out T> {
    data class Success<T>(
        val data: T,
        val rawJson: String,
        val latencyMs: Long,
    ) : ApiResult<T>()

    data class Failure(
        val message: String,
        val isUnauthorized: Boolean = false,
        val isRateLimited: Boolean = false,
        val retryAfterSec: Int? = null,
        val isNetworkError: Boolean = false,
    ) : ApiResult<Nothing>()
}
