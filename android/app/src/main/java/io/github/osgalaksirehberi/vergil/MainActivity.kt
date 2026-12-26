package io.github.osgalaksirehberi.vergil

import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.github.osgalaksirehberi.vergil.ui.navigation.VergilApp
import io.github.osgalaksirehberi.vergil.ui.theme.VergilTheme

class MainActivity : ComponentActivity() {

    private var pendingProjectSlug by mutableStateOf<String?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )

        extractProjectSlug(intent)?.let { pendingProjectSlug = it }

        val container = (application as VergilApplication).container

        setContent {
            VergilTheme {
                VergilApp(
                    container = container,
                    deepLinkProjectSlug = pendingProjectSlug,
                    onDeepLinkConsumed = { pendingProjectSlug = null },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        extractProjectSlug(intent)?.let { pendingProjectSlug = it }
    }

    private fun extractProjectSlug(intent: Intent?): String? =
        intent?.getStringExtra(EXTRA_PROJECT_SLUG)?.takeIf { it.isNotBlank() }

    companion object {
        const val EXTRA_PROJECT_SLUG = "io.github.osgalaksirehberi.vergil.EXTRA_PROJECT_SLUG"
    }
}
