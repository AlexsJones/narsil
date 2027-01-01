package io.github.alexsjones.narsil

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.github.alexsjones.narsil.core.PairingLink
import io.github.alexsjones.narsil.ui.Narsil

class MainActivity : ComponentActivity() {
    /** What the phone's camera read, before it has been agreed to. */
    private var link by mutableStateOf<PairingLink?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) take(intent)
        setContent { Narsil(application as NarsilApp, link, onLink = { link = it }) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        take(intent)
    }

    private fun take(intent: Intent?) {
        intent?.takeIf { it.action == Intent.ACTION_VIEW }?.dataString?.let(PairingLink::parse)?.let { link = it }
    }

    override fun onStart() {
        super.onStart()
        (application as NarsilApp).cameToFront()
    }

    override fun onStop() {
        super.onStop()
        (application as NarsilApp).wentAway()
    }
}
