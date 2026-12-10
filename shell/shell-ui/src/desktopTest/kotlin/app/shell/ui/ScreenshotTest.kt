package app.shell.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.toAwtImage
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.runDesktopComposeUiTest
import androidx.compose.ui.unit.Density
import java.io.File
import javax.imageio.ImageIO
import org.junit.Test

/**
 * UI-030: every width-class boundary in light and dark themes, and at 200%
 * font scale. Images go to build/screenshots for review; the test asserts the
 * layout chosen at each size.
 */
@OptIn(ExperimentalTestApi::class)
class ScreenshotTest {
    private val out = File(System.getProperty("screenshots.dir") ?: "build/screenshots").apply { mkdirs() }
    private val widths = listOf(599, 600, 839, 840, 1199, 1200, 1599, 1600)

    private fun shoot(width: Int, height: Int, mode: ThemeMode, fontScale: Float) = runDesktopComposeUiTest(width, height) {
        val state = sampleState()
        // One pixel per dp, so image sizes equal the dp widths under test.
        setContent { CompositionLocalProvider(LocalDensity provides Density(1f)) { ShellTheme(mode, fontScale) { ShellApp(state, NoIntents) } } }
        val expected = layoutFor(width.toFloat(), height.toFloat(), state.focus)
        onNodeWithTag("layout-${expected.widthClass.name}").assertExists()
        expected.panes.forEach { onNodeWithTag("pane-${it.name}").assertExists() }
        onNodeWithTag("status").assertExists()
        val name = "shell-${width}dp-${mode.name.lowercase()}" + (if (fontScale != 1f) "-font${(fontScale * 100).toInt()}" else "") + ".png"
        ImageIO.write(onRoot().captureToImage().toAwtImage(), "png", File(out, name))
    }

    @Test
    fun ui_030_light() = widths.forEach { shoot(it, 900, ThemeMode.Light, 1f) }

    @Test
    fun ui_030_dark() = widths.forEach { shoot(it, 900, ThemeMode.Dark, 1f) }

    @Test
    fun ui_030_font_scale_200() = widths.forEach { shoot(it, 900, ThemeMode.Dark, 2f) }

    @Test
    fun ui_022_high_contrast() = shoot(1200, 900, ThemeMode.HighContrast, 1f)
}
