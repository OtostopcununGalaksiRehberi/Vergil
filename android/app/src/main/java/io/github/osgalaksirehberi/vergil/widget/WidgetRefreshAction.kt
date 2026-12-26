package io.github.osgalaksirehberi.vergil.widget

import android.content.Context
import androidx.glance.GlanceId
import androidx.glance.action.ActionParameters
import androidx.glance.appwidget.action.ActionCallback
import androidx.glance.appwidget.updateAll
import io.github.osgalaksirehberi.vergil.VergilApplication

class WidgetRefreshAction : ActionCallback {
    override suspend fun onAction(
        context: Context,
        glanceId: GlanceId,
        parameters: ActionParameters,
    ) {
        val app = context.applicationContext as VergilApplication
        app.container.repository.fetchOverview(updateWidget = false)
        VergilWidget().updateAll(context)
    }
}
