package dev.aetherdroid.homenext.icons

/**
 * Pure-Kotlin Nova/ADW `appfilter.xml` icon pack parser.
 * Parses `<item component="ComponentInfo{pkg/cls}" drawable="icon_name" />` entries
 * cleanly without relying on any hidden Android APIs or GPL dependencies.
 */
object IconPackParser {
    private val TAG_REGEX = Regex("""<item\s+([^>]*?)/?>""", setOf(RegexOption.IGNORE_CASE))
    private val ATTR_REGEX = Regex("""([A-Za-z0-9_:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')""")
    private val COMP_REGEX = Regex("""^ComponentInfo\{([^/}]+)/([^}]+)\}$""")

    data class IconPackMap(
        val byComponent: Map<String, String>,
        val byPackage: Map<String, String>,
    ) {
        fun resolve(packageName: String, componentName: String = ""): String? {
            if (componentName.isNotBlank()) {
                byComponent["$packageName/$componentName"]?.let { return it }
            }
            return byPackage[packageName]
        }
    }

    fun parseAppFilterXml(xml: String): IconPackMap {
        val byComponent = LinkedHashMap<String, String>()
        val byPackage = LinkedHashMap<String, String>()

        for (tag in TAG_REGEX.findAll(xml)) {
            val body = tag.groupValues[1]
            var compVal: String? = null
            var drawableVal: String? = null
            for (attr in ATTR_REGEX.findAll(body)) {
                val k = attr.groupValues[1].lowercase()
                val v = (attr.groupValues[2].ifEmpty { attr.groupValues[3] }).trim()
                if (k == "component") compVal = v
                if (k == "drawable") drawableVal = v
            }
            val drawable = drawableVal?.takeIf { it.isNotEmpty() } ?: continue
            val m = compVal?.let { COMP_REGEX.matchEntire(it) } ?: continue
            val pkg = m.groupValues[1].trim()
            val cls = m.groupValues[2].trim()
            if (pkg.isNotEmpty()) {
                byComponent.putIfAbsent("$pkg/$cls", drawable)
                byPackage.putIfAbsent(pkg, drawable)
            }
        }
        return IconPackMap(byComponent, byPackage)
    }
}
