package io.github.alexsjones.narsil.ui

import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import io.github.alexsjones.narsil.R
import io.github.alexsjones.narsil.core.NarsilException
import io.github.alexsjones.narsil.core.PairingLink
import io.github.alexsjones.narsil.core.RefusedException
import kotlinx.coroutines.launch

/**
 * Pairing. A link that came from outside (the camera app, a web page) is shown and agreed to first:
 * whoever wrote it would be who this phone talks to from then on.
 */
@Composable
fun PairPage(link: PairingLink?, onLink: (PairingLink?) -> Unit, current: String?, pair: suspend (PairingLink, String) -> Unit) {
    var busy by remember { mutableStateOf(false) }
    var wrong by remember { mutableStateOf<String?>(null) }
    var typing by rememberSaveable { mutableStateOf(false) }
    var typed by rememberSaveable { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    fun read(text: String) {
        val found = PairingLink.parse(text)
        wrong = if (found == null) "That is not one of narsil's codes. On the computer, run narsil phone pair." else null
        if (found != null) onLink(found)
    }
    val scanner = rememberLauncherForActivityResult(ScanContract()) { it.contents?.let(::read) }

    Column(
        Modifier.fillMaxSize().systemBarsPadding().imePadding().verticalScroll(rememberScrollState()).padding(28.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
    ) {
        Image(painterResource(R.drawable.sword), null, Modifier.size(104.dp))
        Spacer(Modifier.height(20.dp))
        if (link != null) {
            Text("Pair with this computer?", style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
            Spacer(Modifier.height(10.dp))
            Text("${link.host}:${link.port}", style = code, textAlign = TextAlign.Center)
            Spacer(Modifier.height(10.dp))
            Text(
                if (current == null) "Only go on if this is your own computer." else "Only go on if this is your own computer. It takes the place of $current.",
                color = tints.soft, textAlign = TextAlign.Center,
            )
            Spacer(Modifier.height(24.dp))
            Button({
                busy = true
                wrong = null
                scope.launch {
                    try {
                        pair(link, listOf(Build.MANUFACTURER, Build.MODEL).joinToString(" ") { it.replaceFirstChar(Char::uppercase) }.let { if (Build.MODEL.startsWith(Build.MANUFACTURER, true)) Build.MODEL else it })
                    } catch (e: NarsilException) {
                        wrong = e.message
                    } catch (e: RefusedException) {
                        wrong = e.message
                    } finally {
                        busy = false
                    }
                }
            }, Modifier.widthIn(max = 360.dp).fillMaxWidth(), enabled = !busy) { Text(if (busy) "Pairing…" else "Pair") }
            TextButton({ wrong = null; onLink(null) }, enabled = !busy) { Text("Cancel") }
        } else {
            Text("narsil, from your phone", style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
            Spacer(Modifier.height(10.dp))
            Text("Have Tailscale connected on both, then on your computer run:", color = tints.soft, textAlign = TextAlign.Center)
            Spacer(Modifier.height(12.dp))
            SelectionContainer { Text("narsil phone on\nnarsil phone pair", style = code) }
            Spacer(Modifier.height(24.dp))
            Button({
                wrong = null
                scanner.launch(ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE).setPrompt("").setBeepEnabled(false).setOrientationLocked(false))
            }, Modifier.widthIn(max = 360.dp).fillMaxWidth()) { Text("Scan the code") }
            if (typing) {
                OutlinedTextField(typed, { typed = it }, Modifier.widthIn(max = 360.dp).fillMaxWidth().padding(top = 12.dp), label = { Text("narsil://pair…") }, singleLine = true)
                TextButton({ read(typed) }, enabled = typed.isNotBlank()) { Text("Use this link") }
            } else {
                TextButton({ typing = true }) { Text("Paste a link instead") }
            }
        }
        wrong?.let { Text(it, color = tints.bad, textAlign = TextAlign.Center, modifier = Modifier.padding(top = 12.dp)) }
    }
}
