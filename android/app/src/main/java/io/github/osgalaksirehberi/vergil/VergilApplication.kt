package io.github.osgalaksirehberi.vergil

import android.app.Application
import io.github.osgalaksirehberi.vergil.di.AppContainer
import io.github.osgalaksirehberi.vergil.widget.WidgetSyncWorker

class VergilApplication : Application() {

    lateinit var container: AppContainer
        private set

    override fun onCreate() {
        super.onCreate()
        container = AppContainer(this)
        WidgetSyncWorker.schedulePeriodic(this)
    }
}
