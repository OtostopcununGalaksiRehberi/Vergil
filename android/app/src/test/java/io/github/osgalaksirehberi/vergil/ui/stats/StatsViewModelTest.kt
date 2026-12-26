package io.github.osgalaksirehberi.vergil.ui.stats

import io.github.osgalaksirehberi.vergil.data.model.StatsCard
import io.github.osgalaksirehberi.vergil.data.model.StatsRange
import io.github.osgalaksirehberi.vergil.data.model.StatsResponse
import io.github.osgalaksirehberi.vergil.data.model.StatsRow
import io.github.osgalaksirehberi.vergil.data.repository.StatsDataSource
import io.github.osgalaksirehberi.vergil.data.repository.StatsLoadResult
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class StatsViewModelTest {

    private val testDispatcher = StandardTestDispatcher()

    @Before
    fun setUp() {
        Dispatchers.setMain(testDispatcher)
    }

    @After
    fun tearDown() {
        Dispatchers.resetMain()
    }

    @Test
    fun switchingRangeCancelsInFlightFetchAndDisplaysNewRangeData() = runTest(testDispatcher) {
        val allGate = CompletableDeferred<StatsLoadResult>()
        val sevenDayGate = CompletableDeferred<StatsLoadResult>()
        var allCancelled = false

        val fakeSource = object : StatsDataSource {
            override suspend fun getCachedStats(range: StatsRange): Pair<StatsResponse, Long>? = null

            override suspend fun fetchStats(range: StatsRange): StatsLoadResult {
                return when (range) {
                    StatsRange.ALL -> {
                        try {
                            allGate.await()
                        } finally {
                            if (!allGate.isCompleted) {
                                allCancelled = true
                            }
                        }
                    }
                    StatsRange.SEVEN_DAYS -> sevenDayGate.await()
                    StatsRange.THIRTY_DAYS -> sampleResult(range, "30d-val")
                }
            }
        }

        val vm = StatsViewModel(fakeSource)
        testDispatcher.scheduler.runCurrent()

        // Initial ALL fetch is in-flight
        assertEquals(StatsRange.ALL, vm.uiState.value.selectedRange)
        assertTrue(vm.uiState.value.isLoading)

        // Switch to 7d before ALL finishes
        vm.selectRange(StatsRange.SEVEN_DAYS)
        testDispatcher.scheduler.runCurrent()

        assertTrue("Previous in-flight ALL job should be cancelled", allCancelled)
        assertEquals(StatsRange.SEVEN_DAYS, vm.uiState.value.selectedRange)
        assertTrue(vm.uiState.value.isLoading)
        assertTrue(vm.uiState.value.cards.isEmpty())

        // Complete 7d fetch
        sevenDayGate.complete(sampleResult(StatsRange.SEVEN_DAYS, "7d-fresh"))
        advanceUntilIdle()

        assertEquals(StatsRange.SEVEN_DAYS, vm.uiState.value.selectedRange)
        assertFalse(vm.uiState.value.isLoading)
        assertTrue(vm.uiState.value.isOnline)
        assertEquals("7d-fresh", vm.uiState.value.cards.first().badge)
    }

    @Test
    fun switchingRangeShowsCacheImmediatelyThenRefreshesFromNetwork() = runTest(testDispatcher) {
        val thirtyDayNetworkGate = CompletableDeferred<StatsLoadResult>()
        val cached30d = StatsResponse(
            generatedAt = "2026-12-26T10:00:00+03:00",
            range = "30d",
            note = "cache",
            cards = listOf(
                StatsCard(
                    id = "antigravity",
                    title = "Antigravity",
                    badge = "30d-cached",
                    rows = listOf(StatsRow("Toplam", "10")),
                ),
            ),
        )

        val fakeSource = object : StatsDataSource {
            override suspend fun getCachedStats(range: StatsRange): Pair<StatsResponse, Long>? {
                return if (range == StatsRange.THIRTY_DAYS) cached30d to 1234L else null
            }

            override suspend fun fetchStats(range: StatsRange): StatsLoadResult {
                return when (range) {
                    StatsRange.THIRTY_DAYS -> thirtyDayNetworkGate.await()
                    else -> sampleResult(range, "${range.apiValue}-fresh")
                }
            }
        }

        val vm = StatsViewModel(fakeSource)
        advanceUntilIdle()
        assertEquals("all-fresh", vm.uiState.value.cards.first().badge)

        // Switch to 30d: should hydrate cache immediately, then update on fresh network response
        vm.selectRange(StatsRange.THIRTY_DAYS)
        testDispatcher.scheduler.runCurrent()

        assertEquals(StatsRange.THIRTY_DAYS, vm.uiState.value.selectedRange)
        assertTrue(vm.uiState.value.isFromCache)
        assertFalse(vm.uiState.value.isLoading)
        assertEquals("30d-cached", vm.uiState.value.cards.first().badge)

        thirtyDayNetworkGate.complete(sampleResult(StatsRange.THIRTY_DAYS, "30d-network"))
        advanceUntilIdle()

        assertFalse(vm.uiState.value.isFromCache)
        assertTrue(vm.uiState.value.isOnline)
        assertEquals("30d-network", vm.uiState.value.cards.first().badge)
    }

    private fun sampleResult(range: StatsRange, badge: String): StatsLoadResult {
        return StatsLoadResult(
            stats = StatsResponse(
                generatedAt = "2026-12-26T12:00:00+03:00",
                range = range.apiValue,
                note = "Bu PC üzerindeki yerel kayıtlar",
                cards = listOf(
                    StatsCard(
                        id = "antigravity",
                        title = "Antigravity",
                        badge = badge,
                        rows = listOf(StatsRow("Toplam", "42")),
                    ),
                ),
            ),
            isOnline = true,
            isFromCache = false,
            lastSyncedMs = 9999L,
        )
    }
}
