package io.github.alexsjones.narsil

import io.github.alexsjones.narsil.core.Dialer
import io.github.alexsjones.narsil.core.Listener
import io.github.alexsjones.narsil.core.Wire
import java.net.ConnectException
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.SSLException
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener

/** The WebSocket, by OkHttp. */
object OkDialer : Dialer {
    private val http = OkHttpClient.Builder()
        .connectTimeout(12, TimeUnit.SECONDS)
        .pingInterval(20, TimeUnit.SECONDS)
        .build()

    override fun dial(host: String, port: Int, listener: Listener): Wire {
        // Only an emulator, in a build that is not a release, goes without TLS, and only to its own computer.
        val scheme = if (BuildConfig.DEBUG && host == "10.0.2.2") "http" else "https"
        val gone = AtomicBoolean()
        fun closed(why: String) { if (gone.compareAndSet(false, true)) listener.closed(why) }
        val request = Request.Builder().url("$scheme://$host:$port/").build()
        val socket = http.newWebSocket(request, object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) = listener.opened()
            override fun onMessage(webSocket: WebSocket, text: String) = listener.said(text)
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                webSocket.close(1000, null)
                closed("the computer hung up")
            }
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = closed("the computer hung up")
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = closed(why(t, response))
        })
        return object : Wire {
            override fun send(text: String) = socket.send(text)
            override fun close() {
                socket.close(1000, null)
                closed("closed")
            }
        }
    }

    private fun why(t: Throwable, response: Response?): String = when {
        response != null && response.code == 502 -> "The computer is there, but narsil is not running on it"
        response != null -> "Something other than narsil answered (${response.code})"
        t is UnknownHostException -> "The computer was not found. Is Tailscale connected on this phone?"
        t is SocketTimeoutException -> "The computer did not answer. It may be asleep, or Tailscale may be off"
        t is ConnectException -> "The computer did not let the connection in. Is narsil's phone access on?"
        t is SSLException -> "A secure connection could not be made"
        else -> "The connection was lost"
    }
}
