package io.github.alexsjones.narsil.ui

import androidx.activity.compose.BackHandler
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.fillMaxSize
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.alexsjones.narsil.NarsilApp
import io.github.alexsjones.narsil.core.PairingLink

/** Which page is shown: pairing until there is a computer, then the sessions, then one of them. */
@Composable
fun Narsil(app: NarsilApp, link: PairingLink?, onLink: (PairingLink?) -> Unit) = NarsilTheme {
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        val at by app.desk.collectAsStateWithLifecycle()
        var session by rememberSaveable { mutableStateOf<String?>(null) }
        val here = at
        if (here == null || link != null) {
            if (here != null) BackHandler { onLink(null) }
            PairPage(link, onLink, current = here?.paired?.computer, pair = { l, name -> app.pairWith(l, name); session = null; onLink(null) })
            return@Surface
        }
        val id = session
        // (Also after the phone has put the app away and brought it back: the page is remembered, the session is read again.)
        LaunchedEffect(here, id) { if (id == null) here.desk.close() else here.desk.open(id) }
        if (id == null) {
            HomePage(here, onOpen = { session = it }, onUnpair = { app.unpair() })
        } else {
            BackHandler { session = null }
            ChatPage(here.desk, id, onBack = { session = null })
        }
    }
}
