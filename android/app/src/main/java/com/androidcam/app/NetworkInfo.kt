package com.androidcam.app

import java.net.Inet4Address
import java.net.NetworkInterface

data class NetAddress(val name: String, val ip: String, val kind: Kind) {
    enum class Kind { USB, WIFI, OTHER }
}

object NetworkInfo {
    fun addresses(): List<NetAddress> {
        val result = mutableListOf<NetAddress>()
        val ifaces = NetworkInterface.getNetworkInterfaces() ?: return result
        for (iface in ifaces) {
            if (!iface.isUp || iface.isLoopback) continue
            val kind = classify(iface.name, iface.displayName)
            val addrs = iface.inetAddresses.toList()
            for (addr in addrs) {
                if (addr is Inet4Address && !addr.isLoopbackAddress) {
                    result += NetAddress(iface.name, addr.hostAddress ?: continue, kind)
                }
            }
        }
        return result.sortedBy { it.kind.ordinal }
    }

    fun primaryUsbIp(): String? = addresses().firstOrNull { it.kind == NetAddress.Kind.USB }?.ip

    fun primaryWifiIp(): String? = addresses().firstOrNull { it.kind == NetAddress.Kind.WIFI }?.ip

    fun connectionMode(): String {
        val list = addresses()
        val usb = list.any { it.kind == NetAddress.Kind.USB }
        val wifi = list.any { it.kind == NetAddress.Kind.WIFI }
        return when {
            usb && wifi -> "USB + Wi-Fi"
            usb -> "USB tethering"
            wifi -> "Wi-Fi"
            else -> "No IPv4"
        }
    }

    private fun classify(name: String, display: String?): NetAddress.Kind {
        val n = (name + " " + (display ?: "")).lowercase()
        return when {
            n.contains("rndis") || n.contains("usb") || n.contains("ncm") ||
                n.contains("tether") || name.startsWith("usb") -> NetAddress.Kind.USB
            n.contains("wlan") || n.contains("wifi") || n.contains("wlp") || name.startsWith("wl") ->
                NetAddress.Kind.WIFI
            else -> NetAddress.Kind.OTHER
        }
    }
}
