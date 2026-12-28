package io.github.osgalaksirehberi.vergil.di

import android.content.Context
import io.github.osgalaksirehberi.vergil.data.local.VergilPreferences
import io.github.osgalaksirehberi.vergil.data.model.VergilJson
import io.github.osgalaksirehberi.vergil.data.p2p.UniFfiVergilP2pClient
import io.github.osgalaksirehberi.vergil.data.p2p.VergilP2pClient
import io.github.osgalaksirehberi.vergil.data.repository.VergilRepository

class AppContainer(appContext: Context) {
    private val context = appContext.applicationContext

    val json = VergilJson.instance
    val preferences = VergilPreferences(context)
    val p2pClient: VergilP2pClient = UniFfiVergilP2pClient()
    val repository = VergilRepository(
        appContext = context,
        preferences = preferences,
        p2pClient = p2pClient,
        json = json,
    )
}
