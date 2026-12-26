package io.github.osgalaksirehberi.vergil.data.network

import io.github.osgalaksirehberi.vergil.data.model.StopMode
import io.github.osgalaksirehberi.vergil.data.model.StopRequest
import kotlinx.coroutines.test.runTest
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class VergilApiClientTest {

    @Test
    fun `rejects cleartext http URLs when enforceHttps is true`() = runTest {
        val client = VergilApiClient(enforceHttps = true)
        val result = client.getHealth("http://192.168.1.5:8787", "tok")
        assertTrue(result is ApiResult.Failure)
        assertTrue((result as ApiResult.Failure).message.contains("HTTPS"))
    }

    @Test
    fun `sends bearer header and parses health, stop, and 401 responses`() = runTest {
        val server = MockWebServer()
        server.start()
        try {
            val client = VergilApiClient(enforceHttps = false)
            val baseUrl = server.url("/").toString().trimEnd('/')

            // 1. Health 200
            server.enqueue(
                MockResponse()
                    .setResponseCode(200)
                    .setBody("""{"ok":true,"version":"1.0.0","server_time":"2026-12-26T21:10:00+03:00","allow_remote_stop":true}"""),
            )
            val health = client.getHealth(baseUrl, "my-secret-token")
            assertTrue(health is ApiResult.Success)
            val recordedHealth = server.takeRequest()
            assertEquals("Bearer my-secret-token", recordedHealth.getHeader("Authorization"))
            assertEquals("/api/v1/health", recordedHealth.path)

            // 2. Stop POST
            server.enqueue(
                MockResponse()
                    .setResponseCode(200)
                    .setBody("""{"ok":true,"mode":"graceful","new_state":"STOPPING","detail":"STOP.md created"}"""),
            )
            val stop = client.postProjectStop(
                baseUrl = baseUrl,
                token = "my-secret-token",
                slug = "UCB",
                request = StopRequest(mode = StopMode.GRACEFUL),
            )
            assertTrue(stop is ApiResult.Success)
            assertEquals("STOPPING", (stop as ApiResult.Success).data.newState)
            val recordedStop = server.takeRequest()
            assertEquals("POST", recordedStop.method)
            assertEquals("/api/v1/projects/UCB/stop", recordedStop.path)

            // 3. Unauthorized 401
            server.enqueue(
                MockResponse()
                    .setResponseCode(401)
                    .setBody("""{"error":"unauthorized"}"""),
            )
            val unauth = client.getOverview(baseUrl, "bad-token")
            assertTrue(unauth is ApiResult.Failure)
            assertTrue((unauth as ApiResult.Failure).isUnauthorized)
            assertEquals(401, unauth.httpCode)
        } finally {
            server.shutdown()
        }
    }
}
