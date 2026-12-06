"""
Minimal runnable HTTP HIS Bridge example (FastAPI) for HIS_ADAPTER=http.
Replace the in-memory SAMPLE_* records with queries against your clinic HIS
(SQL Server, MySQL, DBF, SQLite, REST API, or FHIR).

Run:
  pip install -r requirements.txt
  HIS_BRIDGE_API_KEY=change-me uvicorn main:app --host 0.0.0.0 --port 5500
"""

from __future__ import annotations

import os
from datetime import datetime, timezone
from typing import Optional

from fastapi import Depends, FastAPI, Header, HTTPException, Query

app = FastAPI(title="Generic HIS Bridge Example", version="1.0.0")
API_KEY = os.getenv("HIS_BRIDGE_API_KEY", "").strip()

# Sample in-memory clinic records for local testing
SAMPLE_PATIENTS = [
    {
        "patientKey": "P000123",
        "patientName": "王小明",
        "gender": "男",
        "birthDate": "1980-03-15",
        "idLast4": "6789",
        "mobile": "0912345678",
        "queueNo": "0001",
        "visitStatus": "waiting",      # waiting | in_consult | finished | other
        "visitStatusRaw": "E",
        "regTime": "09:05",
        "consultStartTime": None,
        "consultEndTime": None,
        "room": "診間1",
        "endedAt": None,
    },
    {
        "patientKey": "P000456",
        "patientName": "林小華",
        "gender": "女",
        "birthDate": "1992-11-20",
        "idLast4": "4321",
        "mobile": "0922333444",
        "queueNo": "0002",
        "visitStatus": "finished",
        "visitStatusRaw": "F",
        "regTime": "09:12",
        "consultStartTime": "09:20:00",
        "consultEndTime": "09:26:30",
        "room": "診間1",
        "endedAt": datetime.now(timezone.utc).isoformat(),
    },
]


def verify_bearer(authorization: Optional[str] = Header(default=None)) -> None:
    if not API_KEY:
        return
    if not authorization or authorization != f"Bearer {API_KEY}":
        raise HTTPException(status_code=401, detail="Unauthorized")


@app.get("/v1/health", dependencies=[Depends(verify_bearer)])
def health():
    return {"ok": True, "detail": "Python FastAPI Sample HIS Bridge ready"}


@app.get("/v1/patients/match", dependencies=[Depends(verify_bearer)])
def match_patients(
    date: str = Query(...),
    birth: str = Query(...),
    method: str = Query(...),
    value: str = Query(...),
    includeCompleted: bool = Query(default=False),
):
    _ = date
    matched = []
    for p in SAMPLE_PATIENTS:
        if not includeCompleted and p["visitStatus"] == "finished":
            continue
        if p["birthDate"] != birth:
            continue
        if method == "id_last4" and p["idLast4"].upper() != value.upper():
            continue
        if method == "name" and p["patientName"].replace(" ", "") != value.replace(" ", ""):
            continue
        matched.append(
            {
                "patientKey": p["patientKey"],
                "patientName": p["patientName"],
                "gender": p["gender"],
                "birthDate": p["birthDate"],
                "idLast4": p["idLast4"],
            }
        )
    return {"patients": matched}


@app.get("/v1/patients/today", dependencies=[Depends(verify_bearer)])
def today_patients(date: str = Query(...)):
    _ = date
    return {
        "patients": [
            {
                "patientKey": p["patientKey"],
                "patientName": p["patientName"],
                "gender": p["gender"],
                "birthDate": p["birthDate"],
                "idLast4": p["idLast4"],
            }
            for p in SAMPLE_PATIENTS
        ]
    }


@app.get("/v1/queue/today", dependencies=[Depends(verify_bearer)])
def today_queue(date: str = Query(...)):
    _ = date
    return {
        "queue": [
            {
                "patientKey": p["patientKey"],
                "queueNo": p["queueNo"],
                "fullName": p["patientName"],
                "visitStatus": p["visitStatus"],
                "visitStatusRaw": p["visitStatusRaw"],
                "regTime": p["regTime"],
                "consultStartTime": p["consultStartTime"],
                "consultEndTime": p["consultEndTime"],
                "room": p["room"],
            }
            for p in SAMPLE_PATIENTS
        ]
    }


@app.get("/v1/patients/{patient_key}/context", dependencies=[Depends(verify_bearer)])
def patient_context(patient_key: str, before: Optional[str] = Query(default=None)):
    _ = before
    p = next((x for x in SAMPLE_PATIENTS if x["patientKey"] == patient_key), None)
    if not p:
        raise HTTPException(status_code=404, detail="Patient not found")
    return {
        "name": p["patientName"],
        "mobile": p["mobile"],
        "history": {
            "ageYears": 46,
            "gender": p["gender"],
            "visitCountLast12Months": 3,
            "lastVisitDaysAgo": 28,
            "recentDiagnoses": ["Essential hypertension"],
            "activeMedications": ["Amlodipine 5mg QD"],
            "abnormalLabHints": [],
        },
        "recentVisits": [
            {
                "diagnoses": ["Essential hypertension"],
                "medications": ["Amlodipine 5mg QD"],
            }
        ],
    }


@app.get("/v1/visits/ended", dependencies=[Depends(verify_bearer)])
def visit_ended(date: str = Query(...), patientKey: str = Query(...)):
    _ = date
    p = next((x for x in SAMPLE_PATIENTS if x["patientKey"] == patientKey), None)
    if not p:
        return {"endedAt": None}
    return {"endedAt": p["endedAt"]}


@app.get("/v1/metrics/visits", dependencies=[Depends(verify_bearer)])
def visit_metrics(from_date: str = Query(..., alias="from"), to_date: str = Query(..., alias="to")):
    return {
        "totalVisits": len(SAMPLE_PATIENTS),
        "waitingMedianMinutes": 11.5,
        "visits": [
            {"date": from_date, "patientKey": "P000123", "consultMinutes": 4.2},
            {"date": to_date, "patientKey": "P000456", "consultMinutes": 6.5},
        ],
    }
