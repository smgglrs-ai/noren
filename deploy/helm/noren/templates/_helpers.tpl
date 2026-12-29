{{/* Standard naming. */}}
{{- define "noren.name" -}}
{{- default "noren" .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "noren.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name (include "noren.name" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "noren.warmPoolName" -}}
{{- printf "%s-agents" (include "noren.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* Gateway Service port. Defaults to the conventional port for the
       scheme: 80 without TLS, 443 with TLS (privileged ports are a
       local-listener concern — the Service presents the port while
       the container keeps listening on 9315). Explicit gatewayPort
       overrides both. */}}
{{- define "noren.gatewayPort" -}}
{{- $default := 80 -}}
{{- if .Values.tls.enabled -}}
{{- $default = 443 -}}
{{- end -}}
{{- .Values.gatewayPort | default $default -}}
{{- end -}}

{{- define "noren.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* Common labels (release-scoped — multiple deployments coexist). */}}
{{- define "noren.labels" -}}
helm.sh/chart: {{ include "noren.chart" . }}
{{ include "noren.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{- define "noren.selectorLabels" -}}
app.kubernetes.io/name: {{ include "noren.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{/* Gateway image reference. */}}
{{- define "noren.image" -}}
{{- with .Values.image -}}
{{- if .registry -}}{{ .registry }}/{{ end }}{{ .repository }}:{{ .tag | default $.Chart.AppVersion }}
{{- end -}}
{{- end -}}

{{/* Agent image reference. */}}
{{- define "noren.agentImage" -}}
{{- with .Values.warmPool.image -}}
{{- if .registry -}}{{ .registry }}/{{ end }}{{ .repository }}:{{ .tag | default $.Chart.AppVersion }}
{{- end -}}
{{- end -}}
