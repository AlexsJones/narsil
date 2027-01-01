package io.github.alexsjones.narsil

import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.util.Base64
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The app in an emulator, used by hand as it were, with a real narsil on the computer under it
 * (ci/emulator.sh starts that, and says in `link` how to pair with it).
 */
@OptIn(ExperimentalTestApi::class)
@RunWith(AndroidJUnit4::class)
class PhoneTest {
    @get:Rule val compose = createEmptyComposeRule()
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    private fun shot(name: String) {
        compose.waitForIdle()
        Thread.sleep(700)
        val dir = File(instrumentation.targetContext.filesDir, "shots").apply { mkdirs() }
        instrumentation.uiAutomation.takeScreenshot()?.let { b -> File(dir, "$name.png").outputStream().use { b.compress(Bitmap.CompressFormat.PNG, 100, it) } }
    }

    private fun see(text: String, patience: Long = 20_000) = compose.waitUntilAtLeastOneExists(hasText(text, substring = true), patience)

    @Test fun aPhoneIsPairedAndWorksThroughTheComputer() {
        val link = String(Base64.decode(InstrumentationRegistry.getArguments().getString("link"), Base64.DEFAULT))
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(link), instrumentation.targetContext, MainActivity::class.java)
        ActivityScenario.launch<MainActivity>(intent).use {
            // A link is agreed to before anything comes of it.
            see("Pair with this computer?")
            shot("1-pair")
            compose.onNodeWithText("Pair").performClick()
            see("Release notes for 2.4")
            shot("2-sessions")

            compose.onNodeWithText("New session").performClick()
            see("What should it do?")
            compose.onNode(hasText("What should it do?") and hasSetTextAction()).performTextInput("Why is the login test failing?")
            shot("3-new")
            compose.onNodeWithText("Start").performClick()

            // It asks; what it would run is there to read, and it goes on when told that it may.
            see("May it use bash?")
            shot("4-asks")
            compose.onNodeWithText("Allow").performClick()
            see("The clock is the cause")
            shot("5-answered")

            // With the keyboard up, as it is for whoever types: what sends has to be in reach over it.
            compose.onNodeWithContentDescription("Message").performClick()
            Thread.sleep(2500)
            compose.onNodeWithContentDescription("Message").performTextInput("Tidy the imports too")
            shot("6-typing")
            compose.onNodeWithContentDescription("Send").performClick()
            // The page has filled: what is new is still what is seen.
            see("Nothing to tidy")
            instrumentation.uiAutomation.executeShellCommand("input keyevent 4").close()
            Thread.sleep(1500)
            shot("7-followed")
            compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("bash"))
            compose.onAllNodesWithText("bash").onFirst().performClick()
            shot("8-details")

            instrumentation.uiAutomation.executeShellCommand("cmd uimode night yes").close()
            Thread.sleep(2500)
            see("The clock is the cause")
            shot("9-dark")
            compose.onNodeWithContentDescription("More").performClick()
            see("Change model")
            shot("10-menu")
            compose.onNodeWithText("Change model").performClick()
            compose.waitUntilAtLeastOneExists(hasText("mock/", substring = true), 20_000)
            shot("11-models")
            instrumentation.uiAutomation.executeShellCommand("input keyevent 4").close()
            compose.waitUntilDoesNotExist(hasText("Model for this session"), 10_000)
            compose.onNodeWithContentDescription("Back").performClick()
            compose.waitUntilAtLeastOneExists(hasContentDescription("Search"), 10_000)
            see("Why is the login test failing?")
            shot("12-sessions-dark")
        }
    }
}
