{{/*
Expand the name of the chart.
*/}}
{{- define "zedis-web.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "zedis-web.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "zedis-web.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels
*/}}
{{- define "zedis-web.labels" -}}
helm.sh/chart: {{ include "zedis-web.chart" . }}
{{ include "zedis-web.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels
*/}}
{{- define "zedis-web.selectorLabels" -}}
app.kubernetes.io/name: {{ include "zedis-web.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
Create the name of the service account to use
*/}}
{{- define "zedis-web.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "zedis-web.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
Normalize config.basePath: empty for root ("", "/"), else "/prefix" with no trailing slash.
*/}}
{{- define "zedis-web.basePath" -}}
{{- $trimmed := trimAll "/" (.Values.config.basePath | default "") -}}
{{- if $trimmed -}}
{{- printf "/%s" $trimmed -}}
{{- end -}}
{{- end }}

{{/*
Probe path with basePath applied.
*/}}
{{- define "zedis-web.healthPath" -}}
{{- printf "%s/v1/health" (include "zedis-web.basePath" .) -}}
{{- end }}

{{- define "zedis-web.readyPath" -}}
{{- printf "%s/v1/ready" (include "zedis-web.basePath" .) -}}
{{- end }}

{{/*
Name of the chart-managed Secret.
*/}}
{{- define "zedis-web.secretName" -}}
{{- printf "%s-secret" (include "zedis-web.fullname" .) -}}
{{- end }}

{{/*
Whether the chart needs to create its managed Secret.
*/}}
{{- define "zedis-web.createSecret" -}}
{{- if or (and .Values.store.url (not .Values.store.existingSecret)) (and .Values.masterKey.value (not .Values.masterKey.existingSecret)) .Values.config.setupToken .Values.config.audit.webhook.url .Values.config.audit.webhook.secret -}}
true
{{- end -}}
{{- end }}

{{/*
Name of the PVC holding /data when persistence is enabled.
*/}}
{{- define "zedis-web.pvcName" -}}
{{- if .Values.persistence.existingClaim -}}
{{- .Values.persistence.existingClaim -}}
{{- else -}}
{{- printf "%s-data" (include "zedis-web.fullname" .) -}}
{{- end -}}
{{- end }}
