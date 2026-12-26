package io.github.osgalaksirehberi.vergil.ui.navigation

import android.net.Uri
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.BarChart
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavGraph.Companion.findStartDestination
import androidx.navigation.NavType
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.currentBackStackEntryAsState
import androidx.navigation.compose.rememberNavController
import androidx.navigation.navArgument
import io.github.osgalaksirehberi.vergil.di.AppContainer
import io.github.osgalaksirehberi.vergil.ui.detail.ProjectDetailScreen
import io.github.osgalaksirehberi.vergil.ui.detail.ProjectDetailViewModel
import io.github.osgalaksirehberi.vergil.ui.projects.ProjectsScreen
import io.github.osgalaksirehberi.vergil.ui.projects.ProjectsViewModel
import io.github.osgalaksirehberi.vergil.ui.settings.SettingsScreen
import io.github.osgalaksirehberi.vergil.ui.settings.SettingsViewModel
import io.github.osgalaksirehberi.vergil.ui.stats.StatsScreen
import io.github.osgalaksirehberi.vergil.ui.stats.StatsViewModel
import io.github.osgalaksirehberi.vergil.ui.theme.VergilColors

object VergilRoutes {
    const val PROJECTS = "projects"
    const val STATS = "stats"
    const val SETTINGS = "settings"
    const val PROJECT_DETAIL_ARG = "slug"
    const val PROJECT_DETAIL = "project_detail/{$PROJECT_DETAIL_ARG}"

    fun projectDetail(slug: String): String =
        "project_detail/${Uri.encode(slug)}"
}

@Composable
fun VergilApp(
    container: AppContainer,
    deepLinkProjectSlug: String?,
    onDeepLinkConsumed: () -> Unit,
) {
    val navController = rememberNavController()
    val backStackEntry by navController.currentBackStackEntryAsState()
    val currentRoute = backStackEntry?.destination?.route

    val showBottomBar = currentRoute == VergilRoutes.PROJECTS || currentRoute == VergilRoutes.STATS

    LaunchedEffect(deepLinkProjectSlug) {
        if (!deepLinkProjectSlug.isNullOrBlank()) {
            navController.navigate(VergilRoutes.projectDetail(deepLinkProjectSlug)) {
                launchSingleTop = true
            }
            onDeepLinkConsumed()
        }
    }

    Scaffold(
        modifier = Modifier.fillMaxSize(),
        containerColor = VergilColors.Background,
        bottomBar = {
            if (showBottomBar) {
                VergilBottomBar(
                    currentRoute = currentRoute,
                    onSelectTab = { route ->
                        navController.navigate(route) {
                            popUpTo(navController.graph.findStartDestination().id) {
                                saveState = true
                            }
                            launchSingleTop = true
                            restoreState = true
                        }
                    },
                )
            }
        },
    ) { innerPadding ->
        NavHost(
            navController = navController,
            startDestination = VergilRoutes.PROJECTS,
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding),
        ) {
            composable(VergilRoutes.PROJECTS) {
                val vm: ProjectsViewModel = viewModel(
                    factory = ProjectsViewModel.Factory(container.repository),
                )
                ProjectsScreen(
                    viewModel = vm,
                    onProjectClick = { slug ->
                        navController.navigate(VergilRoutes.projectDetail(slug))
                    },
                    onSettingsClick = {
                        navController.navigate(VergilRoutes.SETTINGS)
                    },
                )
            }

            composable(VergilRoutes.STATS) {
                val vm: StatsViewModel = viewModel(
                    factory = StatsViewModel.Factory(container.repository),
                )
                StatsScreen(
                    viewModel = vm,
                    onSettingsClick = {
                        navController.navigate(VergilRoutes.SETTINGS)
                    },
                )
            }

            composable(
                route = VergilRoutes.PROJECT_DETAIL,
                arguments = listOf(
                    navArgument(VergilRoutes.PROJECT_DETAIL_ARG) { type = NavType.StringType },
                ),
            ) { entry ->
                val rawSlug = entry.arguments?.getString(VergilRoutes.PROJECT_DETAIL_ARG).orEmpty()
                val slug = Uri.decode(rawSlug)
                val vm: ProjectDetailViewModel = viewModel(
                    key = "project_detail_$slug",
                    factory = ProjectDetailViewModel.Factory(slug, container.repository),
                )
                ProjectDetailScreen(
                    viewModel = vm,
                    onBack = { navController.popBackStack() },
                )
            }

            composable(VergilRoutes.SETTINGS) {
                val vm: SettingsViewModel = viewModel(
                    factory = SettingsViewModel.Factory(container.repository),
                )
                SettingsScreen(
                    viewModel = vm,
                    onBack = { navController.popBackStack() },
                )
            }
        }
    }
}

@Composable
private fun VergilBottomBar(
    currentRoute: String?,
    onSelectTab: (String) -> Unit,
) {
    androidx.compose.foundation.layout.Column {
        HorizontalDivider(color = VergilColors.Border)
        NavigationBar(
            containerColor = VergilColors.Card,
            contentColor = VergilColors.TextPrimary,
        ) {
            NavigationBarItem(
                selected = currentRoute == VergilRoutes.PROJECTS,
                onClick = { onSelectTab(VergilRoutes.PROJECTS) },
                icon = {
                    Icon(
                        imageVector = Icons.Filled.Folder,
                        contentDescription = "Projeler",
                    )
                },
                label = { Text("Projeler") },
                colors = NavigationBarItemDefaults.colors(
                    selectedIconColor = VergilColors.IceBlue,
                    selectedTextColor = VergilColors.IceBlue,
                    unselectedIconColor = VergilColors.TextMuted,
                    unselectedTextColor = VergilColors.TextMuted,
                    indicatorColor = VergilColors.IceBlueMuted,
                ),
            )
            NavigationBarItem(
                selected = currentRoute == VergilRoutes.STATS,
                onClick = { onSelectTab(VergilRoutes.STATS) },
                icon = {
                    Icon(
                        imageVector = Icons.Filled.BarChart,
                        contentDescription = "Istatistik",
                    )
                },
                label = { Text("Istatistik") },
                colors = NavigationBarItemDefaults.colors(
                    selectedIconColor = VergilColors.IceBlue,
                    selectedTextColor = VergilColors.IceBlue,
                    unselectedIconColor = VergilColors.TextMuted,
                    unselectedTextColor = VergilColors.TextMuted,
                    indicatorColor = VergilColors.IceBlueMuted,
                ),
            )
        }
    }
}
